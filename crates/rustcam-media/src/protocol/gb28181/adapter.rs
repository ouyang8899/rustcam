use async_trait::async_trait;
use bytes::BytesMut;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::OwnedWriteHalf;

use chrono::{DateTime, Utc};
use roxmltree::Document;

use super::ptz as ptz_codec;
use crate::protocol::gb28181::GB28181_USER_AGENT;

#[derive(Debug, Clone)]
pub enum PlaybackError {
    DeviceOffline,
    DeviceHasNoRecording,
    DeviceNotFound,
    AuthenticationFailed,
    ServerError(String),
    Busy,
    Timeout,
    Unknown(String),
}

impl std::fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlaybackError::DeviceOffline => write!(f, "设备不在线"),
            PlaybackError::DeviceHasNoRecording => write!(f, "设备在请求的时间段内没有录像"),
            PlaybackError::DeviceNotFound => write!(f, "设备不存在"),
            PlaybackError::AuthenticationFailed => write!(f, "认证失败"),
            PlaybackError::ServerError(s) => write!(f, "服务器错误: {}", s),
            PlaybackError::Busy => write!(f, "设备忙"),
            PlaybackError::Timeout => write!(f, "请求超时"),
            PlaybackError::Unknown(s) => write!(f, "未知错误: {}", s),
        }
    }
}

use crate::common_types::TransportType;
use crate::context::registry;
use crate::media::node::{
    BasicMediaNode, DataType, MediaNode, MediaNodeId, MediaNodeType, SendToReceiversMiddleware,
};

use crate::domain::SessionType;
use crate::protocol::event::{CatalogChannel, ProtocolType, PtzCommand, SignalEvent};

use crate::adapter::media_server::RtpTransport;
use crate::error::{AppError, Result};
use crate::protocol::adapter::SignalAdapter;
use crate::protocol::gb28181::auth::{
    consume_nonce, generate_nonce, parse_sip_authorization, verify_nonce, verify_sip_digest,
    VerifyResult,
};
use crate::protocol::gb28181::sip::{SipMessage, SipMessageBuffer, SipMethod, SipNameAddr, SipUri};
use crate::protocol::gb28181::sip_log;
use crate::protocol::traits::ProtocolDeps;

/// Default lifetime of the platform side alarm subscription.
const DEFAULT_ALARM_SUBSCRIBE_EXPIRES: u32 = 3600;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gb28181Version {
    Gb2016,
    Gb2011,
}

impl Default for Gb28181Version {
    fn default() -> Self {
        Gb28181Version::Gb2016
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RegistrationState {
    Init,
    Registered,
    CatalogSent,
    Failed,
}

impl Default for RegistrationState {
    fn default() -> Self {
        RegistrationState::Init
    }
}

#[derive(Debug, Clone)]
pub struct WaitTimer {
    pub start_at: DateTime<Utc>,
    pub timeout_secs: u64,
    pub max_retries: u32,
    pub retry_count: u32,
}

impl WaitTimer {
    pub fn new(timeout_secs: u64, max_retries: u32) -> Self {
        Self {
            start_at: Utc::now(),
            timeout_secs,
            max_retries,
            retry_count: 0,
        }
    }

    pub fn is_timed_out(&self) -> bool {
        let elapsed = Utc::now().signed_duration_since(self.start_at);
        elapsed.num_seconds() as u64 >= self.timeout_secs
    }

    pub fn should_retry(&self) -> bool {
        self.retry_count < self.max_retries
    }

    pub fn reset(&mut self) {
        self.start_at = Utc::now();
        self.retry_count = 0;
    }

    pub fn reset_with_time(&mut self) {
        self.start_at = Utc::now();
    }

    pub fn increment_retry(&mut self) {
        self.retry_count += 1;
    }
}

#[derive(Debug, Clone)]
pub struct RegistrationTimeout {
    pub catalog_secs: u64,
    pub invite_secs: u64,
    pub streaming_secs: u64,
    pub max_retries: u32,
}

impl Default for RegistrationTimeout {
    fn default() -> Self {
        Self {
            catalog_secs: 10,
            invite_secs: 30,
            streaming_secs: 60,
            max_retries: 3,
        }
    }
}

type GbWriteHalf = Arc<tokio::sync::RwLock<OwnedWriteHalf>>;

#[derive(Clone, PartialEq)]
pub enum SubSessionState {
    Pending,
    Ok,
    Failed,
}

#[derive(Clone)]
pub struct SubSession {
    pub call_id: String,
    pub session_type: SessionType,
    pub device_tag: String,
    pub seq: u32,
    pub channel_id: String,
    pub stream_key: String,
    pub media_server_name: String,

    pub from_uri: String,

    pub to_uri: String,
    pub from_tag: String,
    pub to_tag: Option<String>,
    pub via_branch: String,

    pub server_ip: String,
    pub signaling_ip: String,
    pub server_port: u16,
    pub transport: TransportType,
    pub device_host: String,
    pub device_port: u16,
    pub rtp_port: u16,
    /// Transport the media stream of this session is negotiated with.
    pub media_transport: RtpTransport,
    /// Set once the session already fell back from TCP media to UDP media.
    pub udp_fallback_used: bool,
    /// Requested recording range of a playback session.
    pub playback_range: Option<(DateTime<Utc>, DateTime<Utc>)>,
    pub state: SubSessionState,
    pub retry_count: u32,
    pub max_retries: u32,
    pub device_nated_ip: Option<String>,
    pub device_nated_port: Option<u16>,
    pub node_id: Option<MediaNodeId>,
}

pub struct PendingAudioTalkEntry {
    pub node_id: MediaNodeId,
    pub call_id: String,
    pub from_tag: String,
    pub to_tag: String,
    pub device_host: String,
    pub device_port: u16,
    pub transport: TransportType,
}

#[derive(Clone)]
pub struct Gb28181Adapter {
    pub version: Gb28181Version,
    pub device_tag: Option<String>,
    pub from_uri: Option<String>,
    pub device_id: Option<i64>,
    pub device_name: Option<String>,
    pub seq: Arc<AtomicU32>,
    pub remote_addr: Option<SocketAddr>,
    pub local_addr: Option<SocketAddr>,
    pub recv_buffer: SipMessageBuffer,
    pub write: Option<GbWriteHalf>,
    pub max_buffer_size: usize,
    pub transport: TransportType,
    pub call_id: Option<String>,
    pub from_tag: Option<String>,
    pub to_tag: Option<String>,
    pub udp_peer: Option<SocketAddr>,
    pub registration_expires: Option<u64>,
    pub deps: Arc<ProtocolDeps>,
    pub sessions: Arc<tokio::sync::RwLock<Vec<SubSession>>>,
    pub subscriptions: Arc<tokio::sync::RwLock<HashMap<String, Subscription>>>,
    pub pending_audio_talks: Arc<tokio::sync::RwLock<Vec<PendingAudioTalkEntry>>>,
    pub registration_state: RegistrationState,
    pub wait_timer: Option<WaitTimer>,
    pub event_handler_name: Option<String>,
    pub register_fn:
        Arc<dyn Fn(String, crate::protocol::adapter_manager::AdapterEntry) + Send + Sync>,
    pub unregister_fn: Arc<dyn Fn(String) + Send + Sync>,
    pub last_message_at: Option<chrono::DateTime<chrono::Utc>>,
    pub adapter_entry: Option<crate::protocol::adapter_manager::AdapterEntry>,
    pub waiting_for_reregister: bool,
    pub pending_tcp_active: Arc<
        tokio::sync::RwLock<
            HashMap<
                String,
                (
                    Arc<crate::media::GB28181BroadcastVoiceTransport>,
                    Arc<dyn crate::media::MediaNode>,
                ),
            >,
        >,
    >,
    /// Responses already sent for a SIP transaction, keyed by transaction id.
    /// A retransmitted request must be answered with the very same response
    /// instead of being re-authenticated (RFC 3261 鎼?8.2.1).
    tx_cache: HashMap<String, CachedTx>,
    tx_seq: u64,
    /// Call-ID of the dialog the current To tag belongs to.
    dialog_call_id: Option<String>,
    /// Alarm channel (type code 134) advertised by the device catalog. Alarm
    /// notifications are subscribed on this channel, not on the device id.
    pub alarm_channel_tag: Option<String>,
}

/// Header values taken from the request that is being answered. A response has
/// to echo them (RFC 3261 鎼?.2.6.2): the From/To URIs and tags, the Call-ID
/// and the CSeq of the request.
#[derive(Clone, Debug, Default)]
struct RequestHeaders {
    from_uri: String,
    from_tag: Option<String>,
    to_uri: String,
    to_tag: String,
    call_id: String,
    cseq: String,
    via_branch: String,
    contact: Option<String>,
}

/// A response that was already sent for a given SIP transaction.
#[derive(Debug, Clone)]
struct CachedTx {
    seq: u64,
    created_at: chrono::DateTime<chrono::Utc>,
    response: String,
}

/// How long a sent response stays eligible for retransmission answering.
const TX_CACHE_TTL_SECS: i64 = 120;
/// Upper bound of cached transactions (one device re-registers ~once a minute).
const TX_CACHE_MAX_ENTRIES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionDirection {
    Inbound,
    Outbound,
}

#[derive(Debug, Clone)]
pub struct Subscription {
    pub event_type: String,
    pub expires: u32,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub direction: SubscriptionDirection,
    pub call_id: String,
    pub from_tag: Option<String>,
    pub to_tag: Option<String>,
    pub cseq: u32,
    /// Address of the remote peer, used when the platform refreshes its own
    /// subscription.
    pub remote_host: String,
    pub remote_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupMode {
    Udp,
    TcpPassive,
    TcpActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BroadcastDirection {
    PlatformToDevice,
    DeviceToPlatform,
}

impl Gb28181Adapter {
    async fn get_device_app(&self, channel_id: &str) -> Option<String> {
        self.deps
            .device_lookup
            .find_by_tag(channel_id)
            .await
            .and_then(|d| d.app)
    }

    pub fn set_local_addr(&mut self, addr: SocketAddr) {
        self.local_addr = Some(addr);
    }

    pub fn new(
        deps: ProtocolDeps,
        register_fn: Arc<
            dyn Fn(String, crate::protocol::adapter_manager::AdapterEntry) + Send + Sync,
        >,
        unregister_fn: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            version: Gb28181Version::default(),
            device_tag: None,
            from_uri: None,
            device_id: None,
            device_name: None,
            seq: Arc::new(AtomicU32::new(1)),
            remote_addr: None,
            local_addr: None,
            recv_buffer: SipMessageBuffer::new(),
            write: None,
            max_buffer_size: 1024 * 1024,
            transport: TransportType::Tcp,
            call_id: None,
            from_tag: None,
            to_tag: None,
            udp_peer: None,
            registration_expires: None,
            deps: Arc::new(deps),
            sessions: Arc::new(tokio::sync::RwLock::new(Vec::new())),
            subscriptions: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            pending_audio_talks: Arc::new(tokio::sync::RwLock::new(Vec::new())),
            registration_state: RegistrationState::Init,
            wait_timer: None,
            event_handler_name: None,
            register_fn,
            unregister_fn,
            last_message_at: None,
            adapter_entry: None,
            waiting_for_reregister: false,
            pending_tcp_active: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            tx_cache: HashMap::new(),
            tx_seq: 0,
            dialog_call_id: None,
            alarm_channel_tag: None,
        }
    }

    pub fn registration_expires(&self) -> u64 {
        self.registration_expires.unwrap_or(3600)
    }

    pub fn set_registration_state(&mut self, state: RegistrationState) {
        if self.registration_state != state {
            self.registration_state = state;
            self.wait_timer = None;
        }
    }

    pub fn start_wait_timer(&mut self, timeout_secs: u64, max_retries: u32) {
        self.wait_timer = Some(WaitTimer::new(timeout_secs, max_retries));
    }

    pub fn is_registration_timed_out(&self) -> bool {
        match &self.wait_timer {
            Some(timer) => timer.is_timed_out(),
            None => false,
        }
    }

    pub async fn handle_registration_timeout(&mut self) {
        let device_tag = self.device_tag_str();
        if device_tag.is_empty() {
            return;
        }

        match self.registration_state {
            RegistrationState::Init | RegistrationState::Failed => {
                return;
            }
            RegistrationState::Registered | RegistrationState::CatalogSent => {
                let timer = match &mut self.wait_timer {
                    Some(t) => t,
                    None => return,
                };
                if timer.should_retry() {
                    timer.increment_retry();
                    timer.reset_with_time();
                    let query = self.build_catalog_query();
                    let _ = self.send(&query).await;
                } else {
                    tracing::warn!("[GB28181] Catalog timeout, max retries reached");
                    self.set_registration_state(RegistrationState::Failed);
                }
            }
        }
    }

    pub fn needs_timeout_check(&self) -> bool {
        match &self.wait_timer {
            Some(timer) => timer.is_timed_out(),
            None => false,
        }
    }

    fn truncate_20(s: &str) -> String {
        if s.len() <= 20 {
            s.to_string()
        } else {
            s[..20].to_string()
        }
    }

    fn truncate_32(s: &str) -> String {
        if s.len() <= 32 {
            s.to_string()
        } else {
            s[..32].to_string()
        }
    }

    fn is_valid_gb28181_device_id(id: &str) -> bool {
        let len = id.len();
        if len < 10 || len > 20 {
            return false;
        }
        id.chars().all(|c| c.is_ascii_digit())
    }

    fn parse_ssrc_from_sdp(sdp: &str) -> Option<u32> {
        for line in sdp.lines() {
            let line = line.trim();
            if line.starts_with("y=") {
                let ssrc_str = &line[2..];
                return ssrc_str.parse::<u32>().ok();
            }
        }
        None
    }

    fn parse_audio_codec_from_sdp(sdp: &str) -> Option<(u8, String)> {
        let mut audio_pt = None;
        let mut rtpmap: std::collections::HashMap<u8, String> = std::collections::HashMap::new();

        for line in sdp.lines() {
            let line = line.trim();

            if line.starts_with("m=audio") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 4 {
                    for pt_str in parts[3..].iter() {
                        if let Ok(pt) = pt_str.parse::<u8>() {
                            audio_pt = Some(pt);
                            break;
                        }
                    }
                }
            } else if line.starts_with("a=rtpmap:") {
                let rest = &line[10..];
                if let Some((pt_fmt, rest)) = rest.split_once(' ') {
                    if let Ok(pt) = pt_fmt.parse::<u8>() {
                        let encoding = rest.split('/').next().unwrap_or("").to_uppercase();
                        rtpmap.insert(pt, encoding);
                    }
                }
            }
        }

        if let Some(pt) = audio_pt {
            if let Some(encoding) = rtpmap.get(&pt) {
                return Some((pt, encoding.clone()));
            }
        }

        None
    }

    fn audio_pt_to_codec(pt: u8) -> Option<&'static str> {
        match pt {
            0 => Some("PCMU"),
            8 => Some("PCMA"),
            9 => Some("G722"),
            18 => Some("G729"),
            97 => Some("AAC"),
            _ => None,
        }
    }

    fn parse_subject_device_id(subject: &str) -> Option<String> {
        let parts: Vec<&str> = subject.split(':').collect();
        if parts.len() >= 2 {
            let device_id = parts[0];
            if Self::is_valid_gb28181_device_id(device_id) {
                return Some(device_id.to_string());
            }
        }
        None
    }

    fn parse_sip_message(buffer: &[u8]) -> Option<(String, Vec<(String, String)>, String)> {
        let msg_str = String::from_utf8_lossy(buffer);
        let header_end = msg_str.find("\r\n\r\n")?;
        let header_section = &msg_str[..header_end];

        let mut headers = Vec::new();
        for line in header_section.lines() {
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_lowercase(), v.trim().to_string()));
            }
        }

        let content_length = Self::get_header(&headers, "Content-Length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);

        let body_start = header_end + 4;
        let total_len = body_start + content_length;
        if buffer.len() < total_len {
            return None;
        }

        let first_line = header_section.lines().next()?;
        let body = if content_length > 0 {
            &msg_str[body_start..total_len]
        } else {
            ""
        };

        Some((first_line.to_string(), headers, body.to_string()))
    }

    fn get_header(headers: &[(String, String)], name: &str) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    }

    fn parse_sip_uri(uri: &str) -> String {
        let uri = uri.trim();
        let uri = uri
            .strip_prefix('<')
            .unwrap_or(uri)
            .trim_end_matches('>')
            .trim();
        let uri = uri
            .strip_prefix("sip:")
            .or_else(|| uri.strip_prefix("SIP:"))
            .unwrap_or(uri);
        uri.split('@').next().unwrap_or(uri).trim().to_string()
    }

    fn parse_sip_uri_with_domain(uri: &str) -> String {
        let uri = uri.trim();
        let uri = uri
            .strip_prefix('<')
            .unwrap_or(uri)
            .trim_end_matches('>')
            .trim();
        if uri.to_lowercase().starts_with("sip:") {
            uri.to_string()
        } else {
            format!("sip:{}", uri)
        }
    }

    fn parse_sip_uri_with_domain_only(uri: &str) -> String {
        let uri = uri.trim();
        let uri = uri.strip_prefix('<').unwrap_or(uri);
        if let Some(angle_end) = uri.find('>') {
            let uri_part = &uri[..angle_end];
            if uri_part.to_lowercase().starts_with("sip:") {
                return uri_part.to_string();
            } else {
                return format!("sip:{}", uri_part);
            }
        }
        let uri = uri.split(';').next().unwrap_or(uri).trim();
        if uri.to_lowercase().starts_with("sip:") {
            uri.to_string()
        } else {
            format!("sip:{}", uri)
        }
    }

    fn parse_device_id_from_from_uri(from_uri: &str) -> Option<String> {
        let uri = from_uri.trim();
        let uri = uri.strip_prefix('<').unwrap_or(uri);
        let uri = uri.split('>').next().unwrap_or(uri);
        let uri = uri.split(';').next().unwrap_or(uri);
        let uri = uri.trim();
        let uri = uri.strip_prefix("sip:").unwrap_or(uri);
        if let Some(at_pos) = uri.find('@') {
            let device_id = &uri[..at_pos];
            if !device_id.is_empty() && device_id.len() >= 10 {
                return Some(device_id.to_string());
            }
        }
        None
    }

    fn parse_tag_from_header(header_value: &str) -> Option<String> {
        if let Some(tag_start) = header_value.find("tag=") {
            let after_tag = &header_value[tag_start + 4..];
            let end = after_tag
                .find(&[',', ';', '\r', '\n'][..])
                .unwrap_or(after_tag.len());
            if end > 0 {
                return Some(after_tag[..end].to_string());
            }
        }
        None
    }

    fn parse_from_to_uri_and_tag(header_value: &str) -> (String, Option<String>) {
        let uri = Self::parse_sip_uri_with_domain_only(header_value);
        let tag = Self::parse_tag_from_header(header_value);
        (uri, tag)
    }

    fn parse_contact_host_port(headers: &[(String, String)]) -> Option<(String, u16)> {
        let contact_value = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Contact"))
            .map(|(_, v)| v.trim())?;

        let uri = if contact_value.starts_with('<') && contact_value.ends_with('>') {
            &contact_value[1..contact_value.len() - 1]
        } else {
            contact_value
        };

        let uri = uri.strip_prefix("sip:").unwrap_or(uri);

        if let Some(at_pos) = uri.rfind('@') {
            let host_port = &uri[at_pos + 1..];

            let hp_clean = host_port.split(';').next().unwrap_or(host_port);
            let hp_clean = hp_clean.split('>').next().unwrap_or(hp_clean);

            if let Some(colon_pos) = hp_clean.rfind(':') {
                let host = &hp_clean[..colon_pos];
                let port_str = &hp_clean[colon_pos + 1..];
                if let Ok(port) = port_str.parse::<u16>() {
                    return Some((host.to_string(), port));
                }
            }

            let host =
                hp_clean.trim_end_matches(|c| c == '>' || c == ';' || c == '\r' || c == '\n');
            if !host.is_empty() {
                return Some((host.to_string(), 5060));
            }
        }
        None
    }

    fn parse_via_branch(headers: &[(String, String)]) -> String {
        Self::get_header(headers, "Via")
            .and_then(|v| {
                for part in v.split(';') {
                    let trimmed = part.trim();
                    if trimmed.starts_with("branch=") {
                        return Some(trimmed[7..].to_string());
                    }
                }
                None
            })
            .unwrap_or_else(|| "z9hG4bKdefault".to_string())
    }

    fn parse_via_received(headers: &[(String, String)]) -> Option<String> {
        Self::get_header(headers, "Via").and_then(|v| {
            for part in v.split(';') {
                let trimmed = part.trim();
                if trimmed.starts_with("received=") {
                    return Some(trimmed[9..].to_string());
                }
            }
            None
        })
    }

    fn parse_via_rport(headers: &[(String, String)]) -> Option<u16> {
        Self::get_header(headers, "Via").and_then(|v| {
            for part in v.split(';') {
                let trimmed = part.trim();
                if trimmed.starts_with("rport") {
                    if trimmed == "rport" {
                        return Some(0);
                    }
                    if let Some(val) = trimmed.strip_prefix("rport=") {
                        return val.parse().ok();
                    }
                }
            }
            None
        })
    }

    fn parse_cseq_line(headers: &[(String, String)]) -> String {
        Self::get_header(headers, "CSeq").unwrap_or_else(|| "1 REGISTER".to_string())
    }

    fn parse_xml_field(xml: &str, tag: &str) -> Option<String> {
        if let Ok(doc) = Document::parse(xml) {
            return doc
                .root_element()
                .descendants()
                .find(|n| n.has_tag_name(tag))
                .and_then(|n| n.text().map(|s| s.trim().to_string()));
        }
        // 设备端 XML 常有未转义的 '<',整篇解析失败时退回按标签扫描。
        Self::scan_tag_text(xml, tag)
    }

    /// 在非严格 XML 中按标签扫描文本内容：容忍未闭合标签、未转义特殊字符。
    fn scan_tag_text(xml: &str, tag: &str) -> Option<String> {
        let mut cursor = 0usize;
        while let Some(offset) = xml[cursor..].find('<') {
            let tag_start = cursor + offset;
            let rest = &xml[tag_start + 1..];
            let name_end = rest.find(|c: char| c == '>' || c == '/' || c.is_whitespace())?;
            if &rest[..name_end] == tag {
                let content_start = xml[tag_start..].find('>')? + tag_start + 1;
                let closing = format!("</{tag}>");
                let content_end = xml[content_start..].find(&closing)? + content_start;
                let text = xml[content_start..content_end].trim();
                if text.is_empty() {
                    return None;
                }
                return Some(text.to_string());
            }
            cursor = tag_start + 1;
        }
        None
    }

    fn parse_channel_id(body: &str) -> Option<String> {
        Self::parse_xml_field(body, "ChannelID").or_else(|| Self::parse_xml_field(body, "DeviceID"))
    }

    fn best_direction(pan: f64, tilt: f64, zoom: f64) -> &'static str {
        let p = pan.abs();
        let t = tilt.abs();
        let z = zoom.abs();
        if p >= t && p >= z {
            if pan > 0.0 {
                "right"
            } else {
                "left"
            }
        } else if t >= p && t >= z {
            if tilt > 0.0 {
                "up"
            } else {
                "down"
            }
        } else {
            if zoom > 0.0 {
                "zoom_in"
            } else {
                "zoom_out"
            }
        }
    }

    fn encode_ptz_cmd_compound(pan: f64, tilt: f64, zoom: f64) -> String {
        ptz_codec::encode_compound(pan, tilt, zoom)
    }

    fn encode_ptz_cmd(direction: &str, speed: u8) -> String {
        ptz_codec::encode_direction(direction, ptz_codec::speed_from_percent(speed))
    }

    fn build_ptz_xml(channel_id: &str, direction: &str, speed: u8) -> String {
        let ptz_cmd = Self::encode_ptz_cmd(direction, speed);
        let sn = (chrono::Utc::now().timestamp_millis() % 1_000_000) as u32;
        ptz_codec::build_device_control_xml(channel_id, sn, &ptz_cmd)
    }

    fn build_ptz_xml_compound(channel_id: &str, pan: f64, tilt: f64, zoom: f64) -> String {
        let ptz_cmd = Self::encode_ptz_cmd_compound(pan, tilt, zoom);
        let sn = (chrono::Utc::now().timestamp_millis() % 1_000_000) as u32;
        ptz_codec::build_device_control_xml(channel_id, sn, &ptz_cmd)
    }

    fn build_ptz_xml_preset(
        channel_id: &str,
        action: ptz_codec::PresetAction,
        index: u8,
    ) -> String {
        let ptz_cmd = ptz_codec::encode_preset(action, index);
        let sn = (chrono::Utc::now().timestamp_millis() % 1_000_000) as u32;
        ptz_codec::build_device_control_xml(channel_id, sn, &ptz_cmd)
    }

    fn build_ptz_message(&self, channel_id: &str, body: &str) -> String {
        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let server_port = match self.transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        let server_ip = &self.deps.config.signaling_server.bind_ip;
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;
        let branch = format!("z9hG4bK{}", &call_id[..7]);

        let transport = if self.transport == TransportType::Tcp {
            "TCP"
        } else {
            "UDP"
        };
        let via = format!(
            "SIP/2.0/{} {}:{};branch={};rport",
            transport, server_ip, server_port, branch
        );

        let body_len = body.len();
        let device_addr = self
            .udp_peer
            .or(self.remote_addr)
            .map(|a| a.to_string())
            .unwrap_or_else(|| "0.0.0.0:5060".to_string());
        let to_uri = format!("{}@{}", channel_id, device_addr);
        let from_uri = format!("{}@{}:{}", server_gb_id, server_ip, server_port);
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let contact = self.platform_contact_uri();

        format!(
            "MESSAGE sip:{to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{from_uri}>;domain={server_gb_domain};tag={from_tag}\r\n\
             To: <sip:{to_uri}>\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {sn} MESSAGE\r\n\
             Contact: <{contact}>\r\n\
             Content-Type: Application/MANSCDP+xml\r\n\
             Max-Forwards: 70\r\n\
             User-Agent: {user_agent}\r\n\
             Content-Length: {body_len}\r\n\
             \r\n\
             {body}",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            from_tag = from_tag,
            contact = contact,
            server_gb_domain = server_gb_domain,
            call_id = call_id,
            sn = sn,
            body_len = body_len,
            body = body,
            user_agent = GB28181_USER_AGENT
        )
    }

    fn build_catalog_query(&self) -> Vec<u8> {
        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let device_tag = self.device_tag_str();
        let (platform_id, platform_domain, platform_ip, _platform_port) =
            crate::protocol::gb28181::get_gb28181_platform_config()
                .get()
                .map(|(id, domain, ip, port)| (id.as_str(), domain.as_str(), ip.as_str(), *port))
                .unwrap_or(("00000000000000000000", "0000000000", "0.0.0.0", 5060));

        let server_port = match self.transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };

        let local_ip = if platform_ip == "0.0.0.0" {
            if let Some(ref peer) = self.remote_addr {
                crate::protocol::gb28181::detect_local_ip(peer.ip().to_string().as_str())
                    .unwrap_or_else(|| "0.0.0.0".to_string())
            } else {
                platform_ip.to_string()
            }
        } else {
            platform_ip.to_string()
        };

        let body = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Query><CmdType>Catalog</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<Info><DeviceID>{}</DeviceID></Info></Query>"#,
            sn, device_tag, device_tag
        );

        let ts = chrono::Utc::now().timestamp_millis() % 1000000;
        let call_id = format!("cat-{}", ts);
        let from_uri = SipUri {
            user: Some(platform_id.to_string()),
            host: format!("{}:{}", local_ip, server_port),
            port: None,
            params: HashMap::new(),
        };
        let device_ip = self
            .remote_addr
            .map(|p| p.ip().to_string())
            .unwrap_or_else(|| local_ip.clone());
        let to_uri = SipUri {
            user: Some(device_tag.to_string()),
            host: format!("{}:{}", device_ip, server_port),
            port: None,
            params: HashMap::new(),
        };

        let from_name_addr = SipNameAddr::new(from_uri)
            .with_param("domain", platform_domain)
            .with_param("tag", &format!("cat{}", ts));
        let to_name_addr = SipNameAddr::new(to_uri.clone());

        let via_str = match self.transport {
            TransportType::Tcp => format!(
                "SIP/2.0/TCP {}:{};branch=z9hG4bKcat{}",
                local_ip, server_port, ts
            ),
            TransportType::Udp => format!(
                "SIP/2.0/UDP {}:{};branch=z9hG4bKcat{}",
                local_ip, server_port, ts
            ),
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };

        let msg = SipMessage::request(SipMethod::Message, to_uri)
            .header("via", &via_str)
            .header("from", &from_name_addr.to_string())
            .header("to", &to_name_addr.to_string())
            .header("call-id", &call_id)
            .header("CSeq", &format!("{} MESSAGE", sn))
            .header("contact", &format!("<{}>", self.platform_contact_uri()))
            .header("content-type", "Application/MANSCDP+xml")
            .header("user-agent", GB28181_USER_AGENT)
            .set_body(&body);

        msg.to_string().into_bytes()
    }

    fn parse_catalog_response(&self, body: &str) -> Vec<CatalogChannel> {
        let doc = match Document::parse(body) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("[GB28181] Failed to parse catalog XML: {}", e);
                return Vec::new();
            }
        };

        let mut channels = Vec::new();
        for item in doc
            .root_element()
            .descendants()
            .filter(|n| n.has_tag_name("Item"))
        {
            let get_text = |tag: &str| -> Option<String> {
                item.children()
                    .find(|c| c.has_tag_name(tag))
                    .and_then(|c| c.text())
                    .map(|s| s.trim().to_string())
            };

            let get_info_block = || -> Option<crate::protocol::event::DeviceInfoBlock> {
                item.children()
                    .find(|c| c.has_tag_name("Info"))
                    .map(|info| {
                        let get_info_text = |tag: &str| -> Option<String> {
                            info.children()
                                .find(|c| c.has_tag_name(tag))
                                .and_then(|c| c.text())
                                .map(|s| s.trim().to_string())
                        };
                        crate::protocol::event::DeviceInfoBlock {
                            device_type: get_info_text("DeviceType"),
                            protocol: get_info_text("Protocol"),
                            ptz_type: get_info_text("PTZType").and_then(|v| v.parse::<u8>().ok()),
                            video_input_number: get_info_text("VideoInputNumber")
                                .and_then(|v| v.parse::<u8>().ok()),
                            audio_input_number: get_info_text("AudioInputNumber")
                                .and_then(|v| v.parse::<u8>().ok()),
                            alarm_output_number: get_info_text("AlarmOutputNumber")
                                .and_then(|v| v.parse::<u8>().ok()),
                        }
                    })
            };

            let device_id = get_text("DeviceID").unwrap_or_default();
            if device_id.is_empty() {
                continue;
            }

            let parental = get_text("Parental")
                .and_then(|v| v.parse::<u32>().ok())
                .map(|v| v > 0)
                .unwrap_or(false);

            channels.push(CatalogChannel {
                device_id,
                name: get_text("Name").unwrap_or_default(),
                manufacturer: get_text("Manufacturer"),
                model: get_text("Model"),
                status: get_text("Status").unwrap_or_else(|| "OFF".to_string()),
                parental,
                parent_id: get_text("ParentID"),
                civil_code: get_text("CivilCode"),
                address: get_text("Address"),
                ip_address: get_text("IPAddress"),
                port: get_text("Port").and_then(|v| v.parse::<u16>().ok()),
                owner: get_text("Owner"),
                secrecy: get_text("Secrecy").and_then(|v| v.parse::<u8>().ok()),
                device_type: get_text("DeviceType"),
                ptz_type: get_text("PTZType").and_then(|v| v.parse::<u8>().ok()),
                info: get_info_block(),
            });
        }

        channels
    }

    fn detect_version(body: &str) -> Gb28181Version {
        if body.contains("GB28181") || body.contains("28181") {
            Gb28181Version::Gb2016
        } else {
            Gb28181Version::Gb2016
        }
    }

    fn platform_contact_uri(&self) -> String {
        let server = &self.deps.config.signaling_server;
        let (port, transport) = match self.transport {
            TransportType::Tcp => (server.tcp_signaling_port, "tcp"),
            TransportType::Udp => (server.udp_signaling_port, "udp"),
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        format!(
            "sip:{}@{}:{};transport={}",
            server.server_gb_id, server.bind_ip, port, transport
        )
    }

    fn via_header(&self, branch: &str) -> String {
        let addr = self
            .remote_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| "0.0.0.0".to_string());
        match self.transport {
            TransportType::Tcp => format!("SIP/2.0/TCP {};rport;branch={}", addr, branch),
            TransportType::Udp => format!("SIP/2.0/UDP {};rport;branch={}", addr, branch),
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        }
    }

    fn signaling_via(transport: TransportType, ip: &str, port: u16, branch: &str) -> String {
        match transport {
            TransportType::Tcp => format!("SIP/2.0/TCP {}:{};branch={};rport", ip, port, branch),
            TransportType::Udp => format!("SIP/2.0/UDP {}:{};branch={};rport", ip, port, branch),
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        }
    }

    fn signaling_transport(&self) -> TransportType {
        self.transport
    }

    /// Transport of the media link. The media follows the transport of the SIP
    /// connection unless the device overrides it with `media_transport`. An
    /// unknown override falls back to UDP, which every GB28181 device supports.
    fn resolve_media_transport(
        stream_config: Option<&crate::domain::device::StreamConfig>,
        signaling: TransportType,
    ) -> RtpTransport {
        let forced = stream_config
            .and_then(|c| c.media_transport.as_deref())
            .map(|value| value.trim().to_ascii_lowercase());

        match forced.as_deref() {
            Some("udp") => RtpTransport::Udp,
            Some("tcp") | Some("tcp_passive") | Some("tcp-passive") => RtpTransport::TcpPassive,
            None => match signaling {
                TransportType::Tcp => RtpTransport::TcpPassive,
                _ => RtpTransport::Udp,
            },
            Some(_) => RtpTransport::Udp,
        }
    }

    fn gb28181_ssrc(channel_id: &str) -> String {
        let digits: String = channel_id.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return "0000000000".to_string();
        }
        let tail = if digits.len() > 10 {
            digits[digits.len() - 10..].to_string()
        } else {
            digits
        };
        format!("{:0>10}", tail)
    }

    fn call_id_str(&self) -> String {
        self.call_id
            .clone()
            .unwrap_or_else(|| "rustcam-call-id".to_string())
    }

    fn from_tag_param(&self) -> String {
        self.from_tag
            .as_ref()
            .map(|t| format!(";tag={}", t))
            .unwrap_or_default()
    }

    fn to_tag_param(&self) -> String {
        self.to_tag
            .as_ref()
            .map(|t| format!(";tag={}", t))
            .unwrap_or_default()
    }

    fn build_sip_response_only_headers(
        &self,
        status_code: u16,
        status_text: &str,
        via_branch: &str,
        cseq_line: &str,
        call_id_override: Option<&str>,
    ) -> String {
        self.build_sip_response_only_headers_with_to(
            status_code,
            status_text,
            via_branch,
            cseq_line,
            None,
            None,
            None,
            None,
            None,
            call_id_override,
            None,
        )
    }

    fn build_sip_response_only_headers_with_to(
        &self,
        status_code: u16,
        status_text: &str,
        via_branch: &str,
        cseq_line: &str,
        from_override: Option<&str>,
        from_tag_override: Option<&str>,
        to_override: Option<&str>,
        to_tag_override: Option<&str>,
        contact_override: Option<&str>,
        call_id_override: Option<&str>,
        content_length: Option<usize>,
    ) -> String {
        let expires_line = if let Some(exp) = self.registration_expires {
            format!("Expires: {}\r\n", exp)
        } else {
            String::new()
        };
        let from_uri = from_override.map(|s| s.to_string()).unwrap_or_else(|| {
            self.from_uri
                .clone()
                .unwrap_or_else(|| format!("sip:{}", self.device_tag_str()))
        });
        let from_tag = from_tag_override
            .map(|s| format!(";tag={}", s))
            .unwrap_or_else(|| {
                self.from_tag
                    .as_deref()
                    .map(|t| format!(";tag={}", t))
                    .unwrap_or_default()
            });
        let to_uri = to_override
            .map(|s| s.to_string())
            .unwrap_or_else(|| from_uri.clone());
        let to_tag = to_tag_override
            .map(|s| format!(";tag={}", s))
            .unwrap_or_else(|| {
                self.to_tag
                    .as_deref()
                    .map(|t| format!(";tag={}", t))
                    .unwrap_or_default()
            });
        let contact_line = match contact_override {
            Some(c) => format!("Contact: <{}>\r\n", c),
            None => format!("Contact: <{}>\r\n", self.platform_contact_uri()),
        };
        let call_id = call_id_override
            .unwrap_or_else(|| self.call_id.as_deref().unwrap_or("rustcam-call-id"));

        let (content_type_line, content_length_line) = if let Some(len) = content_length {
            (
                "Content-Type: application/sdp\r\n".to_string(),
                format!("Content-Length: {}\r\n", len),
            )
        } else {
            (String::new(), "Content-Length: 0\r\n".to_string())
        };

        format!(
            "SIP/2.0 {} {}\r\n\
             Via: {}\r\n\
             From: <{}>{}\r\n\
             To: <{}>{}\r\n\
             CSeq: {}\r\n\
             Call-ID: {}\r\n\
             {}\
             {}\
             {}User-Agent: {}\r\n\
             {}\r\n",
            status_code,
            status_text,
            self.via_header(via_branch),
            from_uri,
            from_tag,
            to_uri,
            to_tag,
            cseq_line,
            call_id,
            contact_line,
            expires_line,
            content_type_line,
            GB28181_USER_AGENT,
            content_length_line,
        )
    }

    fn build_ack_message(
        session: &SubSession,
        ack_target: &str,
        ack_to_uri: &str,
        to_tag: &str,
    ) -> String {
        let via = Self::signaling_via(
            session.transport,
            &session.signaling_ip,
            session.server_port,
            &session.via_branch,
        );

        let from_uri_full = if session.from_uri.starts_with("sip:") {
            session.from_uri.clone()
        } else {
            format!("sip:{}", session.from_uri)
        };

        let to_tag_part = if to_tag.is_empty() {
            String::new()
        } else {
            format!(";tag={}", to_tag)
        };

        format!(
            "ACK {ack_target} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <{from_uri}>;tag={from_tag}\r\n\
             To: <sip:{to_uri}>{to_tag}\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {seq} ACK\r\n\
             Max-Forwards: 70\r\n\
             User-Agent: {user_agent}\r\n\
             Content-Length: 0\r\n\
             \r\n",
            ack_target = ack_target,
            via = via,
            from_uri = from_uri_full,
            from_tag = session.from_tag,
            to_uri = ack_to_uri,
            to_tag = to_tag_part,
            call_id = session.call_id,
            seq = session.seq,
            user_agent = GB28181_USER_AGENT
        )
    }

    fn build_register_ok_response(&self, req: &RequestHeaders) -> String {
        self.build_sip_response_only_headers_with_to(
            200,
            "OK",
            &req.via_branch,
            &req.cseq,
            Some(&req.from_uri),
            req.from_tag.as_deref(),
            Some(&req.to_uri),
            Some(&req.to_tag),
            Self::contact_uri(req.contact.as_deref()),
            Some(&req.call_id),
            None,
        )
    }

    fn contact_line(contact: Option<&str>) -> String {
        match contact {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    String::new()
                } else if trimmed.starts_with('<') {
                    format!("Contact: {}\r\n", trimmed)
                } else {
                    format!("Contact: <{}>\r\n", trimmed)
                }
            }
            None => String::new(),
        }
    }

    fn contact_uri(contact: Option<&str>) -> Option<&str> {
        contact.map(|raw| {
            raw.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .trim()
        })
    }

    fn build_401_response(&self, req: &RequestHeaders, realm: &str) -> String {
        let nonce = generate_nonce();
        let from_uri = self.echoed_from_uri(req);
        let to_uri = if req.to_uri.is_empty() {
            from_uri.clone()
        } else {
            req.to_uri.clone()
        };
        let from_tag = req
            .from_tag
            .as_ref()
            .map(|t| format!(";tag={}", t))
            .unwrap_or_else(|| self.from_tag_param());
        let to_tag = if req.to_tag.is_empty() {
            self.to_tag_param()
        } else {
            format!(";tag={}", req.to_tag)
        };
        let www_auth = format!(r#"Digest realm="{}", nonce="{}""#, realm, nonce);
        let contact_line = Self::contact_line(req.contact.as_deref());
        format!(
            "SIP/2.0 401 Unauthorized\r\n\
             Via: {}\r\n\
             From: <{}>{}\r\n\
             To: <{}>{}\r\n\
             CSeq: {}\r\n\
             Call-ID: {}\r\n\
             {contact_line}\
             User-Agent: {}\r\n\
             WWW-Authenticate: {}\r\n\
             Content-Length: 0\r\n\r\n",
            self.via_header(&req.via_branch),
            from_uri,
            from_tag,
            to_uri,
            to_tag,
            req.cseq,
            req.call_id,
            GB28181_USER_AGENT,
            www_auth
        )
    }

    fn build_403_response(&self, req: &RequestHeaders) -> String {
        let from_uri = self.echoed_from_uri(req);
        let to_uri = if req.to_uri.is_empty() {
            from_uri.clone()
        } else {
            req.to_uri.clone()
        };
        let from_tag = req
            .from_tag
            .as_ref()
            .map(|t| format!(";tag={}", t))
            .unwrap_or_else(|| self.from_tag_param());
        let to_tag = if req.to_tag.is_empty() {
            self.to_tag_param()
        } else {
            format!(";tag={}", req.to_tag)
        };
        format!(
            "SIP/2.0 403 Forbidden\r\n\
             Via: {}\r\n\
             From: <{}>{}\r\n\
             To: <{}>{}\r\n\
             CSeq: {}\r\n\
             Call-ID: {}\r\n\
             User-Agent: {}\r\n\
             Content-Length: 0\r\n\r\n",
            self.via_header(&req.via_branch),
            from_uri,
            from_tag,
            to_uri,
            to_tag,
            req.cseq,
            req.call_id,
            GB28181_USER_AGENT
        )
    }

    /// From URI of the request being answered, falling back to the device.
    fn echoed_from_uri(&self, req: &RequestHeaders) -> String {
        if !req.from_uri.is_empty() {
            return req.from_uri.clone();
        }
        let device = self.device_tag_str();
        if device.starts_with("sip:") || device.starts_with("SIP:") {
            device
        } else {
            format!("sip:{}", device)
        }
    }

    fn build_403_response_with_headers(
        &self,
        via_branch: &str,
        cseq_line: &str,
        from_hdr: &str,
        to_hdr: &str,
        call_id_hdr: &str,
    ) -> String {
        format!(
            "SIP/2.0 403 Forbidden\r\n\
             Via: {}\r\n\
             From: {}\r\n\
             To: {}\r\n\
             CSeq: {}\r\n\
             Call-ID: {}\r\n\
             User-Agent: {}\r\n\
             Content-Length: 0\r\n\r\n",
            self.via_header(via_branch),
            from_hdr,
            to_hdr,
            cseq_line,
            call_id_hdr,
            GB28181_USER_AGENT
        )
    }

    fn build_device_info_response(&self) -> String {
        let device_tag = self.device_tag_str();
        let device_name = self.device_name.as_deref().unwrap_or("IPC");
        let sn = self.seq.load(Ordering::SeqCst);
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>DeviceInfo</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<DeviceName>{}</DeviceName><Result>OK</Result><Manufacturer>RustCam</Manufacturer>
<Model>RustCam-GB28181</Model><Firmware>1.0.0</Firmware><Channel>1</Channel>
<Online>1</Online><Status>OK</Status></Notify>"#,
            sn, device_tag, device_name
        )
    }

    fn build_device_status_response(&self) -> String {
        let device_tag = self.device_tag_str();
        let sn = self.seq.load(Ordering::SeqCst);
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>DeviceStatus</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<Online>ON</Online><Status>OK</Status></Notify>"#,
            sn, device_tag
        )
    }

    fn build_device_config_response(&self, config_type: &str) -> String {
        let device_tag = self.device_tag_str();
        let sn = self.seq.load(Ordering::SeqCst);
        let config_item = match config_type {
            "BasicParam" => {
                r#"<BasicParam><VideoEnable>true</VideoEnable><AudioEnable>true</AudioEnable></BasicParam>"#
            }
            "NetworkParam" => {
                r#"<NetworkParam><IPAddress>0.0.0.0</IPAddress><Port>0</Port></NetworkParam>"#
            }
            "VideoParam" => {
                r#"<VideoParam><Resolution>1920x1080</Resolution><BitRate>2048</BitRate><FrameRate>25</FrameRate></VideoParam>"#
            }
            "VideoSrcParam" => {
                r#"<VideoSrcParam><Resolution>1920x1080</Resolution><Quality>85</Quality></VideoSrcParam>"#
            }
            _ => r#"<ConfigParam></ConfigParam>"#,
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>ConfigDownload</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<Result>OK</Result>{}</Notify>"#,
            sn, device_tag, config_item
        )
    }

    fn build_preset_list_response(&self, channel_id: &str) -> String {
        let sn = self.seq.load(Ordering::SeqCst);
        let presets = vec![("1", "Preset 1"), ("2", "Preset 2"), ("3", "Preset 3")];
        let mut preset_items = String::new();
        for (idx, name) in presets {
            preset_items.push_str(&format!(
                r#"<PresetItem><id>{}</id><presetName>{}</presetName></PresetItem>"#,
                idx, name
            ));
        }
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>PresetList</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<PresetList>{}</PresetList></Notify>"#,
            sn, channel_id, preset_items
        )
    }

    fn build_preset_response(
        &self,
        channel_id: &str,
        preset_id: &str,
        preset_name: &str,
        cmd_type: &str,
    ) -> String {
        let sn = self.seq.load(Ordering::SeqCst);
        let result = if cmd_type == "SetPreset" {
            format!(
                r#"<PresetID>{}</PresetID><PresetName>{}</PresetName>"#,
                preset_id, preset_name
            )
        } else {
            String::new()
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>{}</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<Result>OK</Result>{}</Notify>"#,
            cmd_type, sn, channel_id, result
        )
    }

    fn build_sdp(
        &self,
        server_gb_id: &str,
        server_ip: &str,
        rtp_port: u16,
        ssrc: &str,
        config: Option<&crate::domain::device::StreamConfig>,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        media_transport: RtpTransport,
    ) -> String {
        let video_codec = config
            .and_then(|c| c.video_codec.clone())
            .unwrap_or_else(|| "PS".to_string());
        let audio_codec = config
            .and_then(|c| c.audio_codec.clone())
            .unwrap_or_else(|| "PCMA".to_string());
        let stream_mode = config
            .and_then(|c| c.stream_mode.clone())
            .unwrap_or_else(|| "recvonly".to_string());
        let profile_level_id = config.and_then(|c| c.profile_level_id.clone());
        let packaging_mode = config.and_then(|c| c.packaging_mode.clone());
        let sprop_parameter_sets = config.and_then(|c| c.sprop_parameter_sets.clone());

        let video_pt = config
            .and_then(|c| c.video_payload_type)
            .unwrap_or_else(|| Self::codec_to_video_pt(&video_codec));
        let _audio_pt = config
            .and_then(|c| c.audio_payload_type)
            .unwrap_or_else(|| Self::codec_to_audio_pt(&audio_codec));

        let (video_encoding, video_clock) = Self::codec_to_rtp_map(&video_codec);
        let (_audio_encoding, _audio_clock) = Self::codec_to_audio_rtp_map(&audio_codec);

        let mut video_line = match media_transport {
            RtpTransport::Udp => {
                let mut line = format!("m=video {} RTP/AVP {}\r\n", rtp_port, video_pt);
                line.push_str(&format!("a={}\r\n", stream_mode));
                line.push_str(&format!(
                    "a=rtpmap:{} {}/{}\r\n",
                    video_pt, video_encoding, video_clock
                ));
                line.push_str(&format!("a=rtcp:{}\r\n", rtp_port + 1));
                line
            }
            _ => {
                let mut line = format!("m=video {} TCP/RTP/AVP {}\r\n", rtp_port, video_pt);
                line.push_str(&format!("a={}\r\n", stream_mode));
                line.push_str(&format!(
                    "a=rtpmap:{} {}/{}\r\n",
                    video_pt, video_encoding, video_clock
                ));
                line.push_str("a=setup:passive\r\n");
                line
            }
        };

        if let Some(ref pli) = profile_level_id {
            if video_codec == "PS" {
                if let Some(ref pm) = packaging_mode {
                    video_line.push_str(&format!(
                        "a=fmtp:{} profile-level-id={};packaging_mode={}\r\n",
                        video_pt, pli, pm
                    ));
                }
            } else if video_codec == "H264" || video_codec == "H265" {
                if let Some(ref sps) = sprop_parameter_sets {
                    video_line.push_str(&format!(
                        "a=fmtp:{} profile-level-id={};sprop-parameter-sets={}\r\n",
                        video_pt, pli, sps
                    ));
                } else {
                    video_line
                        .push_str(&format!("a=fmtp:{} profile-level-id={}\r\n", video_pt, pli));
                }
            } else {
                video_line.push_str(&format!("a=fmtp:{} profile-level-id={}\r\n", video_pt, pli));
            }
        }

        let audio_line = String::new();

        let (sdp_type, time_range) = if let (Some(start), Some(end)) = (start_time, end_time) {
            (
                "Playback",
                format!(
                    "{} {}",
                    Self::datetime_to_ntp_string(start),
                    Self::datetime_to_ntp_string(end)
                ),
            )
        } else {
            ("Play", "0 0".to_string())
        };

        let mut sdp = format!(
            "v=0\r\n\
             o={} 0 0 IN IP4 {}\r\n\
             s={}\r\n\
             c=IN IP4 {}\r\n\
             t={}\r\n",
            server_gb_id, server_ip, sdp_type, server_ip, time_range
        );

        sdp.push_str(&video_line);
        sdp.push_str(&audio_line);
        sdp.push_str(&format!("y={:010}\r\n", ssrc));

        let video_encoding_for_f = match video_codec.to_uppercase().as_str() {
            "H264" | "H.264" | "AVC" => "264",
            "H265" | "H.265" | "HEVC" => "265",
            "PS" => "PS",
            "MPEG4" | "MP4V" => "mp4v",
            _ => "264",
        };

        let f_line = format!("f=v/{}/90000/25/1/2048\r\n", video_encoding_for_f);
        sdp.push_str(&f_line);

        sdp
    }

    fn datetime_to_ntp_string(dt: DateTime<Utc>) -> String {
        dt.format("%Y%m%d%H%M%S").to_string()
    }

    fn codec_to_video_pt(codec: &str) -> u8 {
        match codec.to_uppercase().as_str() {
            "PS" => 96,
            "H264" | "H.264" => 98,
            "H265" | "H.265" | "HEVC" => 99,
            "MPEG4" | "MP4V" => 97,
            "AVC" => 98,
            _ => 96,
        }
    }

    fn codec_to_audio_pt(codec: &str) -> u8 {
        match codec.to_uppercase().as_str() {
            "PCMA" | "G711A" => 8,
            "PCMU" | "G711U" => 0,
            "AAC" => 97,
            "G722" => 9,
            "G728" => 15,
            "G729" => 18,
            _ => 8,
        }
    }

    fn codec_to_rtp_map(codec: &str) -> (&'static str, u32) {
        match codec.to_uppercase().as_str() {
            "PS" => ("PS", 90000),
            "H264" | "H.264" | "AVC" => ("H264", 90000),
            "H265" | "H.265" | "HEVC" => ("H265", 90000),
            "MPEG4" | "MP4V" => ("MPEG4", 90000),
            _ => ("PS", 90000),
        }
    }

    fn codec_to_audio_rtp_map(codec: &str) -> (&'static str, u32) {
        match codec.to_uppercase().as_str() {
            "PCMA" | "G711A" => ("PCMA", 8000),
            "PCMU" | "G711U" => ("PCMU", 8000),
            "AAC" => ("AAC", 8000),
            "G722" => ("G722", 8000),
            "G728" => ("G728", 16000),
            "G729" => ("G729", 8000),
            _ => ("PCMA", 8000),
        }
    }

    fn build_catalog_response(&self, channel_id: &str) -> String {
        let device_tag = self.device_tag_str();
        let device_name = self.device_name.as_deref().unwrap_or("IPC");
        let sn = self.seq.load(Ordering::SeqCst);
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>{}</SN><DeviceID>{}</DeviceID><SumNum>1</SumNum>
<DeviceList><Item><DeviceID>{}</DeviceID><Name>{}</Name><DeviceType>IPC</DeviceType>
<Manufacturer>RustCam</Manufacturer><Model>IPC</Model><Owner>Owner</Owner>
<CivilCode>CivilCode</CivilCode><Address>Address</Address><Parental>0</Parental>
<SafetyWay>0</SafetyWay><RegisterWay>1</RegisterWay><CertNum>CertNum</CertNum>
<ErrCode>0</ErrCode><Secrecy>0</Secrecy><IPAddress>0.0.0.0</IPAddress><Port>0</Port>
<Password></Password><Status>ON</Status><PTZType>3</PTZType>
<Info><DeviceType>IPC</DeviceType><Protocol>GB28181</Protocol><PTZType>3</PTZType>
<VideoInputNumber>1</VideoInputNumber><AudioInputNumber>1</AudioInputNumber>
<AlarmOutputNumber>0</AlarmOutputNumber></Info></Item></DeviceList></Response>"#,
            sn, device_tag, channel_id, device_name
        )
    }

    fn build_broadcast_notification(&self, target_id: &str) -> String {
        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let source_id = &self.deps.config.signaling_server.server_gb_id;
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify>
<CmdType>Broadcast</CmdType>
<SN>{}</SN>
<SourceID>{}</SourceID>
<TargetID>{}</TargetID>
</Notify>
"#,
            sn, source_id, target_id
        );
        xml
    }

    fn parse_broadcast_answer(&self, body: &str) -> Option<(bool, Option<u16>)> {
        let result = Self::parse_xml_field(body, "Result")?;
        let accept = result.to_lowercase() == "accept" || result.to_lowercase() == "ok";
        let audio_port = Self::parse_xml_field(body, "AudioPort").and_then(|p| p.parse().ok());
        Some((accept, audio_port))
    }

    async fn alloc_rtp_port(
        &self,
        stream_key: &str,
        server_name: Option<&str>,
        transport: RtpTransport,
    ) -> Result<(u16, String, String)> {
        let adapter = if let Some(name) = server_name {
            self.deps.cluster.get_server(name)
        } else {
            None
        };

        let adapter = match adapter {
            Some(a) if a.is_online().await => a,
            _ => {
                if server_name.is_some() {
                    tracing::warn!(
                        "[GB28181] Media server {} unavailable, falling back",
                        server_name.unwrap()
                    );
                }
                match self.deps.cluster.select_server().await {
                    Some(s) => s,
                    None => {
                        return Err(AppError::MediaServerError(
                            "No media server available".to_string(),
                        ))
                    }
                }
            }
        };

        let tag = adapter.tag().to_string();
        match adapter.open_rtp_server(stream_key, 0, transport).await {
            Ok((port, ip)) => Ok((port, ip, tag)),
            Err(e) => {
                tracing::warn!("[GB28181] RTP failed on {}, trying fallback: {}", tag, e);
                if server_name.is_some() {
                    match self.deps.cluster.select_server().await {
                        Some(fallback) => {
                            let fb_tag = fallback.tag().to_string();
                            fallback
                                .open_rtp_server(stream_key, 0, transport)
                                .await
                                .map(|(port, ip)| (port, ip, fb_tag))
                                .map_err(|e2| {
                                    AppError::MediaServerError(format!(
                                        "RTP fallback failed: {}",
                                        e2
                                    ))
                                })
                        }
                        None => Err(AppError::MediaServerError(format!(
                            "No media server available: {}",
                            e
                        ))),
                    }
                } else {
                    Err(AppError::MediaServerError(format!(
                        "No media server available: {}",
                        e
                    )))
                }
            }
        }
    }

    /// Collect the header values a response has to echo back.
    fn build_request_headers(&mut self, headers: &[(String, String)]) -> RequestHeaders {
        let from_hdr = Self::get_header(headers, "From").unwrap_or_default();
        let to_hdr = Self::get_header(headers, "To").unwrap_or_default();
        let (from_uri, from_tag) = Self::parse_from_to_uri_and_tag(&from_hdr);
        let (to_uri, to_tag_hdr) = Self::parse_from_to_uri_and_tag(&to_hdr);
        let call_id = Self::get_header(headers, "Call-ID")
            .unwrap_or_else(|| self.call_id.clone().unwrap_or_default());
        let to_tag = self.dialog_to_tag(&call_id, to_tag_hdr.as_deref());

        RequestHeaders {
            from_uri,
            from_tag,
            to_uri,
            to_tag,
            call_id,
            cseq: Self::parse_cseq_line(headers),
            via_branch: Self::parse_via_branch(headers),
            contact: Self::get_header(headers, "Contact").map(|v| v.trim().to_string()),
        }
    }

    /// To tag of the current dialog. A new Call-ID means a new dialog and
    /// therefore a new tag; a retransmission reuses the cached response.
    fn dialog_to_tag(&mut self, call_id: &str, request_to_tag: Option<&str>) -> String {
        if let Some(tag) = request_to_tag {
            return tag.to_string();
        }
        if self.dialog_call_id.as_deref() != Some(call_id) {
            self.dialog_call_id = Some(call_id.to_string());
            self.to_tag = Some(uuid::Uuid::new_v4().to_string().replace('-', ""));
        }
        self.to_tag.clone().unwrap_or_default()
    }

    /// SIP transaction identifier: Call-ID + CSeq + topmost Via branch.
    /// RFC 3261 鎼?8.2.1 uses the Via branch to detect request retransmissions.
    fn transaction_key(headers: &[(String, String)]) -> String {
        let call_id = Self::get_header(headers, "Call-ID").unwrap_or_default();
        let cseq = Self::parse_cseq_line(headers);
        let branch = Self::parse_via_branch(headers);
        format!("{}|{}|{}", call_id, cseq, branch)
    }

    fn get_cached_response(&self, key: &str) -> Option<String> {
        let entry = self.tx_cache.get(key)?;
        let age = chrono::Utc::now()
            .signed_duration_since(entry.created_at)
            .num_seconds();
        if age > TX_CACHE_TTL_SECS {
            return None;
        }
        Some(entry.response.clone())
    }

    fn cache_response(&mut self, key: &str, response: &str) {
        let now = chrono::Utc::now();
        self.tx_cache.retain(|_, v| {
            now.signed_duration_since(v.created_at).num_seconds() <= TX_CACHE_TTL_SECS
        });

        if self.tx_cache.len() >= TX_CACHE_MAX_ENTRIES {
            if let Some(oldest) = self
                .tx_cache
                .iter()
                .min_by_key(|(_, v)| v.seq)
                .map(|(k, _)| k.clone())
            {
                self.tx_cache.remove(&oldest);
            }
        }

        self.tx_seq += 1;
        self.tx_cache.insert(
            key.to_string(),
            CachedTx {
                seq: self.tx_seq,
                created_at: now,
                response: response.to_string(),
            },
        );
    }

    async fn handle_register(
        &mut self,
        headers: &[(String, String)],
        body: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        let tx_key = Self::transaction_key(headers);

        if let Some(cached) = self.get_cached_response(&tx_key) {
            tracing::debug!(
                "[GB28181] REGISTER retransmission, re-sending the cached response (tx={})",
                tx_key
            );
            return (None, Some(cached));
        }

        let (event, response) = self.handle_register_request(headers, body).await;

        if let Some(ref resp) = response {
            self.cache_response(&tx_key, resp);
        }

        (event, response)
    }

    async fn handle_register_request(
        &mut self,
        headers: &[(String, String)],
        body: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        self.version = Self::detect_version(body);

        let device_id = Self::get_header(headers, "From")
            .or_else(|| Self::get_header(headers, "To"))
            .map(|v| Self::parse_sip_uri(&v))
            .unwrap_or_else(|| "unknown".to_string());

        self.device_tag = Some(device_id.clone());
        if let Some(from_hdr) = Self::get_header(headers, "From") {
            self.from_uri = Some(Self::parse_sip_uri_with_domain_only(&from_hdr));
        }
        if let Some(name) = Self::parse_xml_field(body, "DeviceName") {
            self.device_name = Some(name);
        }

        let expires = Self::get_header(headers, "Expires")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(3600);
        self.registration_expires = Some(expires.clamp(60, 86400));

        if self.call_id.is_none() {
            if let Some(cid) = Self::get_header(headers, "Call-ID") {
                self.call_id = Some(cid);
            }
        }
        if let Some(from_hdr) = Self::get_header(headers, "From") {
            if self.from_tag.is_none() {
                if let Some(tag) = Self::parse_tag_from_header(&from_hdr) {
                    self.from_tag = Some(tag);
                }
            }
        }

        let req = self.build_request_headers(headers);

        let auth_header = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Authorization"))
            .map(|(_, v)| v.as_str());

        if auth_header.is_none() {
            let server_realm = super::get_gb28181_platform_config()
                .get()
                .map(|c| c.1.clone())
                .unwrap_or_else(|| device_id.clone());
            return (None, Some(self.build_401_response(&req, &server_realm)));
        }

        let auth_params = match parse_sip_authorization(auth_header.unwrap()) {
            Some(p) => p,
            None => {
                tracing::warn!(
                    "[GB28181] Failed to parse Authorization header: {}",
                    auth_header.unwrap()
                );
                return (None, Some(self.build_403_response(&req)));
            }
        };
        if !verify_nonce(&auth_params.nonce) {
            let server_realm = super::get_gb28181_platform_config()
                .get()
                .map(|c| c.1.clone())
                .unwrap_or_else(|| device_id.clone());
            tracing::warn!(
                "[GB28181] Invalid nonce from {}, sending 401 with new nonce",
                device_id
            );
            return (None, Some(self.build_401_response(&req, &server_realm)));
        }

        let device_opt = self.deps.device_lookup.find_by_tag(&device_id).await;
        let (username, password, internal_id, device_tag) = match device_opt {
            Some(d) => (
                d.device_tag.clone().unwrap_or_default(),
                d.device_password.clone().unwrap_or_default(),
                d.id,
                Some(d.device_tag.unwrap_or_default()),
            ),
            None => {
                tracing::warn!(
                    "[GB28181] Device not found: {}, sending 401 to trigger re-registration",
                    device_id
                );
                let server_realm = super::get_gb28181_platform_config()
                    .get()
                    .map(|c| c.1.clone())
                    .unwrap_or_else(|| device_id.clone());
                return (None, Some(self.build_401_response(&req, &server_realm)));
            }
        };
        if auth_params.username != username {
            tracing::warn!(
                "[GB28181] Username mismatch: auth={} vs db={}, sending 401 to trigger re-registration",
                auth_params.username,
                username
            );
            let server_realm = super::get_gb28181_platform_config()
                .get()
                .map(|c| c.1.clone())
                .unwrap_or_else(|| device_id.clone());
            return (None, Some(self.build_401_response(&req, &server_realm)));
        }

        match verify_sip_digest(&auth_params, &password, "REGISTER") {
            VerifyResult::Valid => {
                consume_nonce(&auth_params.nonce);
                self.device_id = Some(internal_id as i64);

                let prev_state = self.registration_state;
                self.set_registration_state(RegistrationState::Registered);
                self.waiting_for_reregister = false;

                if let Some(ref entry) = self.adapter_entry {
                    (self.register_fn)(device_id.clone(), entry.clone());
                } else {
                    tracing::error!("[GB28181] adapter_entry not set for device {}", device_id);
                }
                let _ = self.deps.device_lookup.set_online(&device_id).await;

                if let Some((host, port)) = Self::parse_contact_host_port(headers) {
                    let _ = self
                        .deps
                        .device_lookup
                        .update_device_host_port(&device_id, &host, port)
                        .await;
                }

                let event = if prev_state == RegistrationState::Init {
                    self.set_registration_state(RegistrationState::CatalogSent);
                    let query = self.build_catalog_query();
                    let _ = self.send(&query).await;
                    self.start_wait_timer(30, 3);
                    if let Err(e) = self.subscribe_alarm().await {
                        tracing::warn!(
                            "[GB28181] Failed to subscribe alarm events for {}: {}",
                            device_id,
                            e
                        );
                    }
                    if let Err(e) = self.arm_device_guard().await {
                        tracing::warn!(
                            "[GB28181] Failed to send GuardCmd SetGuard to {}: {}",
                            device_id,
                            e
                        );
                    }
                    SignalEvent::DeviceRegister {
                        device_id: internal_id,
                        device_tag,
                        name: self
                            .device_name
                            .clone()
                            .unwrap_or_else(|| "GB28181 Device".to_string()),
                        stream_key: None,
                        manufacturer: Self::parse_xml_field(body, "Manufacturer"),
                        model: Self::parse_xml_field(body, "Model"),
                        protocol: ProtocolType::Gb28181,
                    }
                } else {
                    SignalEvent::DeviceKeepalive {
                        device_id: internal_id,
                        device_tag,
                        timestamp: chrono::Utc::now(),
                    }
                };

                (Some(event), Some(self.build_register_ok_response(&req)))
            }
            _ => (None, Some(self.build_403_response(&req))),
        }
    }

    async fn handle_message(
        &mut self,
        headers: &[(String, String)],
        body: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        let call_id = Self::get_header(headers, "Call-ID")
            .unwrap_or_else(|| self.call_id.clone().unwrap_or_default());
        if self.call_id.is_none() {
            self.call_id = Some(call_id.clone());
        }
        let via_branch = Self::parse_via_branch(headers);
        let cseq = Self::parse_cseq_line(headers);

        let from_hdr = Self::get_header(headers, "From").unwrap_or_default();
        let to_hdr = Self::get_header(headers, "To").unwrap_or_default();
        let (request_from_uri, request_from_tag) = Self::parse_from_to_uri_and_tag(&from_hdr);
        let (request_to_uri, _) = Self::parse_from_to_uri_and_tag(&to_hdr);
        let req = self.build_request_headers(headers);

        if self.registration_state == RegistrationState::Init {
            if !self.waiting_for_reregister {
                let from_hdr = Self::get_header(headers, "From").unwrap_or_default();
                let device_id_from_header = Self::parse_sip_uri(&from_hdr);

                tracing::warn!(
                    "[GB28181] Device in Init state, rejecting MESSAGE (force re-registration)"
                );
                let call_id_hdr = Self::get_header(headers, "Call-ID").unwrap_or_default();
                let resp = self.build_403_response_with_headers(
                    &via_branch,
                    &cseq,
                    &from_hdr,
                    &to_hdr,
                    &call_id_hdr,
                );

                if let Err(e) = self.send(resp.as_bytes()).await {
                    tracing::error!("[GB28181] Failed to send 403 response: {}", e);
                }

                if !device_id_from_header.is_empty() {
                    if let Err(e) = self.send_unregister(&device_id_from_header).await {
                        tracing::error!("[GB28181] Failed to send unregister: {}", e);
                    }
                }

                self.waiting_for_reregister = true;
            } else {
            }
            return (None, None);
        }

        let device_tag = self.device_tag_str();

        if body.contains("<Response>") && body.contains("Broadcast") {
            let (accept, audio_port) = self.parse_broadcast_answer(body).unwrap_or((false, None));

            if accept {
                return (
                    Some(SignalEvent::AudioBroadcastAccept {
                        device_id: self.device_id_i64(),
                        device_tag: Some(device_tag.clone()),
                        channel_id: device_tag.clone(),
                        audio_port: audio_port.unwrap_or(0),
                    }),
                    Some(self.build_sip_response_only_headers_with_to(
                        200,
                        "OK",
                        &via_branch,
                        &cseq,
                        Some(&request_from_uri),
                        request_from_tag.as_deref(),
                        Some(&request_to_uri),
                        None,
                        None,
                        Some(&call_id),
                        None,
                    )),
                );
            } else {
                let is_busy = body.to_lowercase().contains("voice talk is busy")
                    || body.to_lowercase().contains("busy");
                if is_busy {
                    tracing::warn!("[GB28181] Device reported busy, attempting to clear session");
                    let sessions = self.sessions.read().await;
                    if let Some(session) = sessions.iter().find(|s| {
                        s.device_tag == device_tag && s.session_type == SessionType::Broadcast
                    }) {
                        let session_clone = session.clone();
                        drop(sessions);
                        if let Err(e) = self.send_bye_to_session(&session_clone).await {
                            tracing::warn!("[GB28181] Failed to send BYE: {}", e);
                        }
                    } else {
                        tracing::warn!("[GB28181] No broadcast SubSession found");
                    }
                }
                return (
                    Some(SignalEvent::AudioBroadcastReject {
                        device_id: self.device_id_i64(),
                        device_tag: Some(device_tag.clone()),
                        channel_id: device_tag.clone(),
                        message: Some("Device rejected broadcast".to_string()),
                    }),
                    Some(self.build_sip_response_only_headers_with_to(
                        200,
                        "OK",
                        &via_branch,
                        &cseq,
                        Some(&request_from_uri),
                        request_from_tag.as_deref(),
                        Some(&request_to_uri),
                        None,
                        None,
                        Some(&call_id),
                        None,
                    )),
                );
            }
        }

        if body.contains("<Response>") && body.contains("Catalog") {
            let channels = self.parse_catalog_response(body);
            let channels = channels
                .into_iter()
                .map(|mut ch| {
                    if ch.parent_id.as_deref() != Some(&device_tag) {
                        ch.parent_id = Some(device_tag.clone());
                    }
                    ch
                })
                .collect::<Vec<_>>();
            for (_i, _ch) in channels.iter().enumerate() {}
            if channels.is_empty() {
                self.set_registration_state(RegistrationState::Registered);
                let device_channel = CatalogChannel {
                    device_id: device_tag.clone(),
                    name: "Camera 01".to_string(),
                    manufacturer: None,
                    model: None,
                    status: "ON".to_string(),
                    parental: false,
                    parent_id: Some(device_tag.clone()),
                    civil_code: None,
                    address: None,
                    ip_address: None,
                    port: None,
                    owner: None,
                    secrecy: None,
                    device_type: None,
                    ptz_type: None,
                    info: None,
                };
                return (
                    Some(SignalEvent::CatalogResponse {
                        device_id: self.device_id_i64(),
                        device_tag: Some(device_tag.clone()),
                        channels: vec![device_channel],
                    }),
                    Some(self.build_sip_response_only_headers_with_to(
                        200,
                        "OK",
                        &via_branch,
                        &cseq,
                        Some(&request_from_uri),
                        request_from_tag.as_deref(),
                        Some(&request_to_uri),
                        None,
                        None,
                        Some(&call_id),
                        None,
                    )),
                );
            }
            self.set_registration_state(RegistrationState::Registered);
            if let Some(alarm_tag) = Self::alarm_channel_of(&channels) {
                let has_subscription = {
                    let subs = self.subscriptions.read().await;
                    subs.values().any(|sub| {
                        sub.direction == SubscriptionDirection::Outbound
                            && sub.event_type == "alarm"
                    })
                };
                if Self::alarm_subscription_needed(
                    self.alarm_channel_tag.as_deref(),
                    &alarm_tag,
                    has_subscription,
                ) {
                    self.alarm_channel_tag = Some(alarm_tag.clone());
                    if let Err(e) = self.subscribe_alarm().await {
                        tracing::warn!(
                            "[GB28181] Failed to subscribe alarm channel {} for {}: {}",
                            alarm_tag,
                            device_tag,
                            e
                        );
                    }
                }
            }
            return (
                Some(SignalEvent::CatalogResponse {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                    channels,
                }),
                Some(self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None,
                )),
            );
        }

        if let Some(alarm_event) = self.parse_alarm_event(body) {
            return (
                Some(alarm_event),
                Some(self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None,
                )),
            );
        }

        if body.contains("<Response>") && body.contains("DeviceControl") {
            return (
                None,
                Some(self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None,
                )),
            );
        }

        if body.contains("Catalog") || body.contains("Query") {
            let channel_id =
                Self::parse_channel_id(body).unwrap_or_else(|| "00000000000000000000".to_string());
            let catalog_xml = self.build_catalog_response(&channel_id);
            let resp = format!(
                "{}\r\n{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                )
                .trim_end_matches("\r\n\r\n"),
                catalog_xml
            );
            return (
                Some(SignalEvent::QueryDeviceInfo {
                    device_tag: Some(device_tag.clone()),
                }),
                Some(resp),
            );
        }
        if body.contains("DeviceInfo") {
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_device_info_response()
            );
            return (
                Some(SignalEvent::QueryDeviceInfo {
                    device_tag: Some(device_tag.clone()),
                }),
                Some(resp),
            );
        }
        if body.contains("DeviceStatus") {
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_device_status_response()
            );
            return (
                Some(SignalEvent::QueryDeviceStatus {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                }),
                Some(resp),
            );
        }
        if body.contains("ConfigDownload") || body.contains("DeviceConfig") {
            let config_type = Self::parse_xml_field(body, "ConfigType")
                .unwrap_or_else(|| "BasicParam".to_string());
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_device_config_response(&config_type)
            );
            return (
                Some(SignalEvent::QueryDeviceConfig {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                    config_type,
                }),
                Some(resp),
            );
        }
        if body.contains("ListPreset") || body.contains("PresetList") {
            let channel_id = Self::parse_channel_id(body).unwrap_or_else(|| device_tag.clone());
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_preset_list_response(&channel_id)
            );
            return (
                Some(SignalEvent::PresetQuery {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                    channel_id,
                }),
                Some(resp),
            );
        }
        if body.contains("SetPreset") {
            let channel_id = Self::parse_channel_id(body).unwrap_or_else(|| device_tag.clone());
            let preset_id =
                Self::parse_xml_field(body, "PresetID").unwrap_or_else(|| "1".to_string());
            let preset_name =
                Self::parse_xml_field(body, "PresetName").unwrap_or_else(|| "Preset".to_string());
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_preset_response(&channel_id, &preset_id, &preset_name, "SetPreset")
            );
            return (
                Some(SignalEvent::PresetSet {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                    channel_id,
                    preset_name,
                }),
                Some(resp),
            );
        }
        if body.contains("GotoPreset") {
            let channel_id = Self::parse_channel_id(body).unwrap_or_else(|| device_tag.clone());
            let preset_index = Self::parse_xml_field(body, "PresetIndex")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_preset_response(
                    &channel_id,
                    &preset_index.to_string(),
                    "",
                    "GotoPreset"
                )
            );
            return (
                Some(SignalEvent::PresetGoto {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                    channel_id,
                    preset_index,
                }),
                Some(resp),
            );
        }
        if body.contains("RemovePreset") {
            let channel_id = Self::parse_channel_id(body).unwrap_or_else(|| device_tag.clone());
            let preset_index = Self::parse_xml_field(body, "PresetID")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            let resp = format!(
                "{}{}",
                self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None
                ),
                self.build_preset_response(
                    &channel_id,
                    &preset_index.to_string(),
                    "",
                    "RemovePreset"
                )
            );
            return (
                Some(SignalEvent::PresetRemove {
                    device_id: self.device_id_i64(),
                    device_tag: Some(device_tag.clone()),
                    channel_id,
                    preset_index,
                }),
                Some(resp),
            );
        }

        if !body.contains("Keepalive") {
            tracing::warn!(
                "[GB28181] Unrecognised MESSAGE body from {}, body: {}",
                device_tag,
                Self::body_summary(body)
            );
        }

        match self.registration_state {
            RegistrationState::Init => {
                tracing::warn!(
                    "[GB28181] Keepalive in Init state, sending 401 to trigger re-registration"
                );
                let server_realm = super::get_gb28181_platform_config()
                    .get()
                    .map(|c| c.1.clone())
                    .unwrap_or_else(|| self.device_tag_str());
                let resp = self.build_401_response(&req, &server_realm);
                return (None, Some(resp));
            }
            RegistrationState::Registered => {}
            RegistrationState::CatalogSent => {}
            RegistrationState::Failed => {
                tracing::warn!("[GB28181] Keepalive in Failed state");
            }
        }
        (
            Some(SignalEvent::DeviceKeepalive {
                device_id: self.device_id_i64(),
                device_tag: Some(device_tag.clone()),
                timestamp: chrono::Utc::now(),
            }),
            Some(self.build_sip_response_only_headers_with_to(
                200,
                "OK",
                &via_branch,
                &cseq,
                Some(&request_from_uri),
                request_from_tag.as_deref(),
                Some(&request_to_uri),
                None,
                None,
                Some(&call_id),
                None,
            )),
        )
    }

    async fn handle_notify(
        &mut self,
        headers: &[(String, String)],
        body: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        let req = self.build_request_headers(headers);

        self.resolve_device_identity(headers).await;

        let event = self.parse_alarm_event(body);

        if event.is_none() && Self::looks_like_alarm(body) {
            tracing::warn!(
                "[GB28181] Unrecognised alarm notification from {}, body: {}",
                self.device_tag_str(),
                Self::body_summary(body)
            );
        }

        let subscription_state = Self::get_header(headers, "Subscription-State")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if subscription_state.contains("terminated") {
            let call_id = req.call_id.clone();
            self.subscriptions
                .write()
                .await
                .retain(|_, sub| sub.call_id != call_id);
        }

        let response = self.build_sip_response_only_headers_with_to(
            200,
            "OK",
            &req.via_branch,
            &req.cseq,
            Some(&req.from_uri),
            req.from_tag.as_deref(),
            Some(&req.to_uri),
            Some(&req.to_tag),
            None,
            Some(&req.call_id),
            None,
        );

        (event, Some(response))
    }

    async fn handle_bye(
        &mut self,
        headers: &[(String, String)],
    ) -> (Option<SignalEvent>, Option<String>) {
        let via_branch = Self::parse_via_branch(headers);
        let cseq = Self::parse_cseq_line(headers);
        let call_id = Self::get_header(headers, "Call-ID").unwrap_or_default();
        let from_hdr = Self::get_header(headers, "From").unwrap_or_default();
        let to_hdr = Self::get_header(headers, "To").unwrap_or_default();
        let (request_from_uri, request_from_tag) = Self::parse_from_to_uri_and_tag(&from_hdr);
        let (request_to_uri, _) = Self::parse_from_to_uri_and_tag(&to_hdr);
        let req = self.build_request_headers(headers);

        if self.registration_state == RegistrationState::Init {
            tracing::warn!("[GB28181] BYE: device not registered, rejecting");
            return (None, Some(self.build_403_response(&req)));
        }

        let sub_session = {
            let sessions = self.sessions.read().await;
            sessions.iter().find(|s| s.call_id == call_id).cloned()
        };

        if let Some(session) = sub_session {
            if session.device_tag == session.channel_id {
                if session.session_type != SessionType::Broadcast {
                    if let Some(app) = self.get_device_app(&session.channel_id).await {
                        let _ = self
                            .deps
                            .stream_manager
                            .stop_stream(&app, &session.stream_key)
                            .await;
                    }
                } else {
                }

                self.sessions.write().await.retain(|s| s.call_id != call_id);
                return (
                    Some(SignalEvent::StopPlay {
                        device_tag: Some(session.channel_id.clone()),
                        session_id: session.stream_key.clone(),
                        session_type: session.session_type.clone(),
                    }),
                    Some(self.build_sip_response_only_headers_with_to(
                        200,
                        "OK",
                        &via_branch,
                        &cseq,
                        Some(&request_from_uri),
                        request_from_tag.as_deref(),
                        Some(&request_to_uri),
                        None,
                        None,
                        Some(&call_id),
                        None,
                    )),
                );
            }
            if session.session_type != SessionType::Broadcast {
                if let Some(app) = self.get_device_app(&session.channel_id).await {
                    let _ = self
                        .deps
                        .stream_manager
                        .stop_stream(&app, &session.stream_key)
                        .await;
                }
            } else {
            }

            self.sessions.write().await.retain(|s| s.call_id != call_id);
            return (
                Some(SignalEvent::StopPlay {
                    device_tag: Some(session.channel_id.clone()),
                    session_id: session.stream_key.clone(),
                    session_type: session.session_type.clone(),
                }),
                Some(self.build_sip_response_only_headers_with_to(
                    200,
                    "OK",
                    &via_branch,
                    &cseq,
                    Some(&request_from_uri),
                    request_from_tag.as_deref(),
                    Some(&request_to_uri),
                    None,
                    None,
                    Some(&call_id),
                    None,
                )),
            );
        }
        tracing::warn!(
            "[GB28181] BYE with unknown Call-ID: {}, responding OK without modifying sessions",
            call_id
        );

        (
            None,
            Some(self.build_sip_response_only_headers_with_to(
                200,
                "OK",
                &via_branch,
                &cseq,
                Some(&request_from_uri),
                request_from_tag.as_deref(),
                Some(&request_to_uri),
                None,
                None,
                Some(&call_id),
                None,
            )),
        )
    }

    async fn handle_ack(
        &self,
        headers: &[(String, String)],
    ) -> (Option<SignalEvent>, Option<String>) {
        let call_id = Self::get_header(headers, "Call-ID").unwrap_or_default();

        if let Some((transport, node)) = self.pending_tcp_active.write().await.remove(&call_id) {
            match transport.connect().await {
                Ok(()) => {
                    transport.activate(node.clone());
                }
                Err(e) => {
                    tracing::error!("[GB28181] TCP active connect failed: {}", e);
                }
            }
        }

        let sessions = self.sessions.read().await;
        if let Some(session) = sessions.iter().find(|s| s.call_id == call_id) {
            if let Some(ref source_node_id) = session.node_id {
                if session.session_type == SessionType::Broadcast {
                    let event = crate::protocol::event::SignalEvent::AudioTalkReady {
                        node_id: source_node_id.clone(),
                    };
                    let _ = self.deps.event_publisher.publish(event).await;
                }
            }
        } else {
            tracing::warn!(
                "[GB28181] ACK for unknown session: {}, active_sessions={}",
                call_id,
                sessions.len()
            );
        }
        (None, None)
    }

    async fn handle_sip_response(
        &mut self,
        first_line: &str,
        headers: &[(String, String)],
        body: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        let call_id = Self::get_header(headers, "Call-ID").unwrap_or_default();
        let cseq_line = Self::get_header(headers, "CSeq").unwrap_or_default();
        let is_invite_response = cseq_line.to_lowercase().contains("invite");

        if cseq_line.to_lowercase().contains("subscribe") {
            let code: u16 = first_line
                .split_whitespace()
                .nth(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if (200..300).contains(&code) {
                if let Some(to_header) = Self::get_header(headers, "To") {
                    let (_, to_tag) = Self::parse_from_to_uri_and_tag(&to_header);
                    if let Some(to_tag) = to_tag {
                        let mut subs = self.subscriptions.write().await;
                        Self::apply_subscribe_response(&mut subs, &call_id, &to_tag);
                    }
                }
            }
        }

        if !is_invite_response {
            let code: u16 = first_line
                .split_whitespace()
                .nth(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if (200..300).contains(&code) {
                tracing::debug!(
                    "[GB28181] SIP 2xx response: device={:?} call_id={} cseq={} status={}",
                    self.device_tag,
                    call_id,
                    cseq_line,
                    first_line
                );
            } else {
                tracing::warn!(
                    "[GB28181] SIP non-2xx response: device={:?} call_id={} cseq={} status={}",
                    self.device_tag,
                    call_id,
                    cseq_line,
                    first_line
                );
            }
        }

        let sub_session = self
            .sessions
            .read()
            .await
            .iter()
            .find(|s| s.call_id == call_id)
            .cloned();

        let Some(session) = sub_session else {
            return (None, None);
        };

        if !is_invite_response {
            return (None, None);
        }

        let is_200 = first_line.contains(" 200 ");

        let sdp_type = if session.session_type == SessionType::Playback {
            "Playback"
        } else {
            "Real-time"
        };

        let parse_error_code = |line: &str| -> Option<u16> {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                parts[1].parse().ok()
            } else {
                None
            }
        };

        let error_message = if first_line.contains(" 488 ") {
            Some("设备在请求的时间段内没有录像".to_string())
        } else if first_line.contains(" 404 ") {
            Some("设备不存在".to_string())
        } else if first_line.contains(" 401 ") || first_line.contains(" 403 ") {
            Some("认证失败".to_string())
        } else if first_line.contains(" 600 ") {
            Some("设备忙".to_string())
        } else if first_line.contains(" 500 ") || first_line.contains(" 503 ") {
            Some("服务器错误".to_string())
        } else {
            None
        };

        if let Some(msg) = error_message {
            let error_code = parse_error_code(first_line);
            tracing::warn!(
                "[GB28181] {} INVITE rejected: channel={}, call_id={}, error={}",
                sdp_type,
                session.channel_id,
                call_id,
                msg
            );

            if session.session_type == SessionType::Playback {
                let device_id = self.device_id.unwrap_or(0);
                let event = crate::protocol::event::SignalEvent::PlaybackResult {
                    device_id,
                    device_tag: self.device_tag.clone(),
                    session_id: call_id.clone(),
                    success: false,
                    error_code,
                    error_message: Some(msg),
                };
                if let Err(e) = self.deps.event_publisher.publish(event).await {
                    tracing::warn!("[GB28181] Failed to publish PlaybackResult event: {}", e);
                }
            }

            self.sessions.write().await.retain(|s| s.call_id != call_id);
            return (None, None);
        }

        if !is_200 {
            return (None, None);
        }

        // The device answered with UDP media although the platform offered TCP.
        // Such a device cannot push over TCP, so the offer is repeated with a
        // UDP port: the device needs a reachable UDP port to send the stream to.
        let device_answered_udp = session.media_transport == RtpTransport::TcpPassive
            && !session.udp_fallback_used
            && matches!(
                session.session_type,
                SessionType::Play | SessionType::Playback
            )
            && Self::answered_media_transport(body) == Some(SetupMode::Udp);

        if device_answered_udp && self.fallback_to_udp_media(&session).await.is_ok() {
            return (None, None);
        }

        let _udp_peer_str = self
            .udp_peer
            .map(|a| a.to_string())
            .unwrap_or_else(|| "NONE".to_string());
        let _via_header = Self::get_header(headers, "Via").unwrap_or_else(|| "MISSING".to_string());
        let _to_header = Self::get_header(headers, "To").unwrap_or_else(|| "MISSING".to_string());
        let _contact_header =
            Self::get_header(headers, "Contact").unwrap_or_else(|| "MISSING".to_string());

        let via_received = Self::parse_via_received(headers);
        let via_rport = Self::parse_via_rport(headers);

        if let (Some(received_ip), Some(rport)) = (&via_received, via_rport) {
            let sessions = &mut *self.sessions.write().await;
            if let Some(s) = sessions.iter_mut().find(|s| s.call_id == call_id) {
                s.device_nated_ip = Some(received_ip.clone());
                s.device_nated_port = Some(rport);
            }
        }

        let to_tag = Self::get_header(headers, "To").and_then(|v| Self::parse_tag_from_header(&v));

        if let Some(expected_tag) = &session.to_tag {
            if let Some(received_tag) = &to_tag {
                if received_tag != expected_tag {
                    tracing::warn!(
                        "[GB28181] To-tag mismatch! expected={} received={}, Call-ID={}",
                        expected_tag,
                        received_tag,
                        session.call_id
                    );
                }
            }
        }

        let to_tag_to_use = to_tag.clone().unwrap_or_default();
        if session.to_tag.is_none() && to_tag.is_some() {
            let sessions = &mut *self.sessions.write().await;
            if let Some(s) = sessions.iter_mut().find(|s| s.call_id == call_id) {
                s.to_tag = to_tag.clone();
            }
        }

        let use_contact = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Contact"))
            .and_then(|(_k, v)| {
                let v = v.trim();
                let uri = v
                    .strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .or_else(|| Some(v))
                    .map(|s| s.to_string())?;

                let without_sip = uri
                    .strip_prefix("sip:")
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| uri.clone());

                let parts: Vec<&str> = without_sip.rsplitn(2, '@').collect();
                if parts.len() == 2 {
                    let host_port = parts[0].to_string();

                    let device_id = parts[1].to_string();
                    let hp_parts: Vec<&str> = host_port.rsplitn(2, ':').collect();
                    if hp_parts.len() == 2 {
                        let host = hp_parts[1];
                        let port: u16 = hp_parts[0].parse().ok()?;
                        Some((device_id, host.to_string(), port))
                    } else {
                        Some((device_id, host_port.to_string(), 5060))
                    }
                } else {
                    None
                }
            });

        let server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let (ack_target, ack_to_uri) = match use_contact {
            Some((device_id, host, port)) if port > 0 => {
                let target = format!("sip:{}@{}:{}", device_id, host, port);

                let to_uri = format!("{}@{}:{}", device_id, host, port);
                (target, to_uri)
            }
            _ => {
                let target = format!("sip:{}@{}", session.channel_id, server_gb_domain);
                let to_uri = format!("{}@{}", session.channel_id, server_gb_domain);
                (target, to_uri)
            }
        };

        let ack = Self::build_ack_message(&session, &ack_target, &ack_to_uri, &to_tag_to_use);

        if let Err(e) = self.send(ack.as_bytes()).await {
            tracing::error!("[GB28181] ACK send failed: {}", e);
        } else {
        }

        let channel_tag = &session.channel_id;
        let device_tag = self.device_tag_str();
        let start_result = self
            .deps
            .stream_manager
            .start_gb28181_stream(&device_tag, channel_tag, &session.stream_key)
            .await;

        if start_result.is_ok() {
            let sessions = &mut *self.sessions.write().await;
            if let Some(s) = sessions.iter_mut().find(|s| s.call_id == call_id) {
                s.state = SubSessionState::Ok;
            }

            if let Some(app) = self.get_device_app(&session.channel_id).await {
                if let Some(stream) = self
                    .deps
                    .stream_manager
                    .get_stream_by_stream_key(&app, &session.stream_key)
                    .await
                {
                    let mut s = stream.clone();
                    s.start();
                    let _ = self.deps.stream_manager.update_stream_state(&s).await;
                }
            }

            if session.session_type == SessionType::Playback {
                let event = crate::protocol::event::SignalEvent::PlaybackResult {
                    device_id: self.device_id.unwrap_or(0),
                    device_tag: self.device_tag.clone(),
                    session_id: call_id.clone(),
                    success: true,
                    error_code: None,
                    error_message: None,
                };
                if let Err(e) = self.deps.event_publisher.publish(event).await {
                    tracing::warn!("[GB28181] Failed to publish PlaybackResult event: {}", e);
                }
            }
        } else {
            tracing::error!(
                "[GB28181] Failed to start stream: channel={} err={:?}",
                session.channel_id,
                start_result
            );

            if session.session_type == SessionType::Playback {
                let event = crate::protocol::event::SignalEvent::PlaybackResult {
                    device_id: self.device_id.unwrap_or(0),
                    device_tag: self.device_tag.clone(),
                    session_id: call_id.clone(),
                    success: false,
                    error_code: None,
                    error_message: Some("流启动失败".to_string()),
                };
                if let Err(e) = self.deps.event_publisher.publish(event).await {
                    tracing::warn!("[GB28181] Failed to publish PlaybackResult event: {}", e);
                }
            }
        }

        (
            Some(SignalEvent::StartPlay {
                device_tag: Some(session.channel_id.clone()),
                session_id: session.stream_key.clone(),
                channel_id: Some(session.channel_id.clone()),
                transport: match session.media_transport {
                    RtpTransport::Udp => TransportType::Udp,
                    _ => TransportType::Tcp,
                },
                media_server_name: Some(session.media_server_name.clone()),
                session_type: session.session_type.clone(),
            }),
            None,
        )
    }

    fn handle_options(&mut self, headers: &[(String, String)]) -> Option<String> {
        let call_id = Self::get_header(headers, "Call-ID").unwrap_or_else(|| self.call_id_str());
        Some(self.build_sip_response_only_headers_with_to(
            200,
            "OK",
            &Self::parse_via_branch(headers),
            &Self::parse_cseq_line(headers),
            None,
            None,
            None,
            None,
            None,
            Some(&call_id),
            None,
        ))
    }

    async fn handle_subscribe(
        &mut self,
        headers: &[(String, String)],
        _body: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        let via_branch = Self::parse_via_branch(headers);
        let cseq = Self::parse_cseq_line(headers);

        if self.registration_state == RegistrationState::Init {
            tracing::warn!("[GB28181] SUBSCRIBE: device not registered, rejecting");
            let req = self.build_request_headers(headers);
            return (None, Some(self.build_403_response(&req)));
        }

        let event_type = Self::get_header(headers, "Event")
            .map(|value| value.split(';').next().unwrap_or("").trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "presence".to_string());

        let expires = Self::get_header(headers, "Expires")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(3600);

        let device_tag = self.device_tag_str();
        let device_id = self.device_id_i64();
        let call_id = Self::get_header(headers, "Call-ID").unwrap_or_default();
        let from_tag = Self::get_header(headers, "From")
            .and_then(|value| Self::parse_from_to_uri_and_tag(&value).1);
        let cseq = cseq
            .split_whitespace()
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);

        let sub_key = format!("in:{}:{}", device_id, event_type);
        let subscription = Subscription {
            event_type: event_type.clone(),
            expires,
            created_at: chrono::Utc::now(),
            direction: SubscriptionDirection::Inbound,
            call_id,
            from_tag,
            to_tag: None,
            cseq,
            remote_host: String::new(),
            remote_port: 0,
        };
        self.subscriptions
            .write()
            .await
            .insert(sub_key, subscription);

        let contact = self.platform_contact_uri();
        let resp = format!(
            "SIP/2.0 200 OK\r\n\
             Via: {}\r\n\
             From: <sip:{}>\r\n\
             To: <sip:{}>;tag={}\r\n\
             Call-ID: {}\r\n\
             CSeq: {} SUBSCRIBE\r\n\
             Expires: {}\r\n\
             Contact: <{}>\r\n\
             User-Agent: {}\r\n\
             Content-Length: 0\r\n\r\n",
            self.via_header(&via_branch),
            device_tag,
            self.deps.config.signaling_server.server_gb_id,
            self.to_tag.as_deref().unwrap_or(""),
            Self::get_header(headers, "Call-ID").unwrap_or_default(),
            cseq,
            expires,
            contact,
            GB28181_USER_AGENT
        );

        (
            Some(SignalEvent::DeviceSubscribe {
                device_id,
                device_tag: Some(device_tag),
                event_types: vec![event_type],
                expires,
            }),
            Some(resp),
        )
    }

    pub async fn cleanup_expired_subscriptions(&self) -> usize {
        let mut count = 0;
        let now = chrono::Utc::now();
        let mut subs = self.subscriptions.write().await;
        let keys_to_remove: Vec<String> = subs
            .iter()
            .filter(|(_, sub)| {
                let age = now.signed_duration_since(sub.created_at);
                age.num_seconds() as u32 >= sub.expires
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys_to_remove {
            subs.remove(&key);
            count += 1;
        }
        if count > 0 {}
        count
    }

    async fn handle_audio_invite_from_device(
        &mut self,
        headers: &[(String, String)],
        body: &str,
        _first_line: &str,
        via_branch: &str,
        cseq: &str,
    ) -> (Option<SignalEvent>, Option<String>) {
        let device_tag = self.device_tag_str();

        if self.to_tag.is_none() {
            self.to_tag = Some(uuid::Uuid::new_v4().to_string().replace("-", ""));
        }

        let sdp_info = self.parse_audio_invite_sdp(body);

        if let Some((ssrc, device_ip, device_audio_port)) = sdp_info {
            let setup_mode = self.parse_setup_mode(body);

            let direction = Self::parse_broadcast_direction(headers);

            let app = match self.deps.device_lookup.find_by_tag(&device_tag).await {
                Some(d) => d.app.unwrap_or_else(|| "default".to_string()),
                None => "default".to_string(),
            };
            let _broadcast_key = format!("{}_{}_broadcast", app, device_tag);
            let _session_key_device = format!("{}_{}", app, device_tag);

            let from_hdr = Self::get_header(headers, "From").unwrap_or_default();
            let (from_uri, _) = Self::parse_from_to_uri_and_tag(&from_hdr);
            let invite_device_id = Self::parse_device_id_from_from_uri(&from_uri);

            let source_node_id = {
                let mut pending = self.pending_audio_talks.write().await;
                if let Some(pos) = pending.iter().position(|e| {
                    if let Some(ref invite_id) = invite_device_id {
                        e.node_id.device_tag == *invite_id
                    } else {
                        e.node_id.device_tag == device_tag
                    }
                }) {
                    pending.remove(pos).node_id
                } else {
                    tracing::error!("[GB28181] No matching pending audio talk found for device {} (invite_device_id: {:?})", device_tag, invite_device_id);
                    let error_resp = self.build_sip_response_only_headers(
                        500,
                        "Internal Server Error",
                        via_branch,
                        cseq,
                        None,
                    );
                    return (None, Some(error_resp));
                }
            };

            let channel_id = source_node_id
                .channel_tag
                .clone()
                .unwrap_or_else(|| device_tag.clone());

            match setup_mode {
                SetupMode::Udp => {
                    if let Some(manager) = crate::media::get_rtp_server_manager() {
                        match manager
                            .allocate_udp(&device_tag, &device_tag, "broadcast_voice")
                            .await
                        {
                            Ok((port, allocated_ssrc, _)) => {
                                let peer_addr: SocketAddr =
                                    format!("{}:{}", device_ip, device_audio_port)
                                        .parse()
                                        .unwrap_or_else(|_| "0.0.0.0:0".parse().unwrap());

                                if let Some(udp_server) = manager.get_udp_server(port).await {
                                    let transport_ssrc =
                                        if ssrc != 0 { ssrc } else { allocated_ssrc };
                                    let transport =
                                        crate::media::GB28181BroadcastVoiceTransport::new_udp(
                                            udp_server,
                                            peer_addr,
                                            transport_ssrc,
                                            8,
                                        );

                                    let node_id = crate::media::MediaNodeId::new(
                                        crate::media::MediaNodeType::GB28181_BROADCAST_VOICE,
                                        &self.device_tag.clone().unwrap_or_default(),
                                        Some(channel_id.clone()),
                                    );
                                    let node: Arc<dyn crate::media::MediaNode> =
                                        Arc::new(crate::media::BasicMediaNode::new(
                                            node_id,
                                            transport.clone(),
                                        ));

                                    node.add_send_chain(
                                        crate::media::MediaNodeType::WebSocket,
                                        Box::new(SendToReceiversMiddleware::new(
                                            Arc::downgrade(&node),
                                            crate::media::MediaNodeType::WebSocket,
                                        )),
                                    );

                                    transport.activate(node.clone());

                                    if let Some(mgr) = crate::media::get_media_session_manager() {
                                        let session = mgr.get_or_create(&device_tag);
                                        session.start_broadcast(&channel_id.clone(), node.clone());
                                        if let Err(e) = session.add_node(node.clone()) {
                                            tracing::warn!("[GB28181] Failed to add broadcast node to session: {}", e);
                                        } else {
                                        }
                                    }
                                }

                                let response_sdp = self.build_audio_invite_response_udp(
                                    port,
                                    if ssrc != 0 { ssrc } else { allocated_ssrc },
                                    direction,
                                );

                                let session_media_transport = RtpTransport::Udp;

                                let to_hdr = Self::get_header(headers, "To").unwrap_or_default();
                                let (to_uri, _) = Self::parse_from_to_uri_and_tag(&to_hdr);

                                let contact_uri = self.platform_contact_uri();

                                let call_id = Self::get_header(headers, "Call-ID")
                                    .unwrap_or_else(|| self.call_id_str());

                                let from_hdr =
                                    Self::get_header(headers, "From").unwrap_or_default();
                                let (from_uri, from_tag) =
                                    Self::parse_from_to_uri_and_tag(&from_hdr);

                                let cseq_num: u32 = cseq
                                    .split_whitespace()
                                    .next()
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(1);

                                let session = SubSession {
                                    call_id: call_id.clone(),
                                    session_type: SessionType::Broadcast,
                                    device_tag: device_tag.clone(),
                                    seq: cseq_num,
                                    channel_id: channel_id.clone(),
                                    stream_key: format!("{}_{}_broadcast", app, device_tag),
                                    media_server_name: "default".to_string(),
                                    from_uri: format!("sip:{}", from_uri),
                                    to_uri: to_uri.clone(),
                                    from_tag: from_tag.clone().unwrap_or_default(),
                                    to_tag: self.to_tag.clone(),
                                    via_branch: via_branch.to_string(),
                                    server_ip: self
                                        .deps
                                        .config
                                        .signaling_server
                                        .rtp_bind_addr
                                        .clone(),
                                    signaling_ip: self
                                        .deps
                                        .config
                                        .signaling_server
                                        .rtp_bind_addr
                                        .clone(),
                                    server_port: port,
                                    transport: TransportType::Tcp,
                                    device_host: device_ip.clone(),
                                    device_port: device_audio_port,
                                    rtp_port: port,
                                    media_transport: session_media_transport,
                                    udp_fallback_used: false,
                                    playback_range: None,
                                    state: SubSessionState::Ok,
                                    retry_count: 0,
                                    max_retries: 3,
                                    device_nated_ip: None,
                                    device_nated_port: None,
                                    node_id: Some(source_node_id.clone()),
                                };

                                {
                                    let mut sessions = self.sessions.write().await;
                                    sessions.push(session);
                                }

                                let response = format!(
                                    "{}\r\n{}",
                                    self.build_sip_response_only_headers_with_to(
                                        200,
                                        "OK",
                                        via_branch,
                                        cseq,
                                        Some(&from_uri),
                                        from_tag.as_deref(),
                                        Some(&to_uri),
                                        None,
                                        Some(&contact_uri),
                                        Some(&call_id),
                                        Some(response_sdp.len())
                                    ),
                                    response_sdp
                                );

                                let event = crate::protocol::event::SignalEvent::AudioTalkReady {
                                    node_id: source_node_id.clone(),
                                };
                                let _ = self.deps.event_publisher.publish(event).await;

                                return (
                                    Some(SignalEvent::AudioBroadcastInvite {
                                        device_id: self.device_id_i64(),
                                        device_tag: Some(device_tag.clone()),
                                        ssrc,
                                        sdp: body.to_string(),
                                    }),
                                    Some(response),
                                );
                            }
                            Err(e) => {
                                tracing::error!(
                                    "[GB28181] Failed to allocate UDP port for broadcast: {}",
                                    e
                                );
                            }
                        }
                    }
                }
                SetupMode::TcpPassive => {
                    if let Some(manager) = crate::media::get_rtp_server_manager() {
                        match manager
                            .allocate_tcp(&device_tag, &device_tag, "broadcast_voice")
                            .await
                        {
                            Ok((port, allocated_ssrc, tcp_server)) => {
                                let device_tag_clone = device_tag.clone();
                                let channel_id_clone = channel_id.clone();
                                let transport_ssrc = if ssrc != 0 { ssrc } else { allocated_ssrc };

                                let transport =
                                    crate::media::GB28181BroadcastVoiceTransport::new_tcp_passive(
                                        tcp_server.clone(),
                                        transport_ssrc,
                                        8,
                                    );

                                tokio::spawn(async move {
                                    match transport.accept().await {
                                        Ok(_addr) => {
                                            let node_id = MediaNodeId::new(
                                                MediaNodeType::GB28181_BROADCAST_VOICE,
                                                &device_tag_clone,
                                                Some(channel_id_clone.clone()),
                                            );
                                            let node: Arc<dyn MediaNode> = Arc::new(
                                                BasicMediaNode::new(node_id, transport.clone()),
                                            );

                                            node.add_send_chain(
                                                MediaNodeType::WebSocket,
                                                Box::new(SendToReceiversMiddleware::new(
                                                    Arc::downgrade(&node),
                                                    MediaNodeType::WebSocket,
                                                )),
                                            );

                                            transport.activate(node.clone());

                                            if let Some(mgr) =
                                                crate::media::get_media_session_manager()
                                            {
                                                let session = mgr.get_or_create(&device_tag_clone);
                                                session.start_broadcast(
                                                    &channel_id_clone,
                                                    node.clone(),
                                                );
                                                if let Err(e) = session.add_node(node.clone()) {
                                                    tracing::warn!("[GB28181] Failed to add TCP passive node to session: {}", e);
                                                } else {
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            tracing::error!(
                                                "[GB28181] TCP passive accept error: {}",
                                                e
                                            );
                                        }
                                    }
                                });

                                let response_sdp = self.build_audio_invite_response_tcp(
                                    port,
                                    if ssrc != 0 { ssrc } else { allocated_ssrc },
                                );

                                let session_media_transport = RtpTransport::TcpPassive;

                                let to_hdr = Self::get_header(headers, "To").unwrap_or_default();
                                let (to_uri, _) = Self::parse_from_to_uri_and_tag(&to_hdr);
                                let contact_uri = self.platform_contact_uri();
                                let call_id = Self::get_header(headers, "Call-ID")
                                    .unwrap_or_else(|| self.call_id_str());
                                let from_hdr =
                                    Self::get_header(headers, "From").unwrap_or_default();
                                let (from_uri, from_tag) =
                                    Self::parse_from_to_uri_and_tag(&from_hdr);

                                let cseq_num: u32 = cseq
                                    .split_whitespace()
                                    .next()
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(1);

                                let session = SubSession {
                                    call_id: call_id.clone(),
                                    session_type: SessionType::Broadcast,
                                    device_tag: device_tag.clone(),
                                    seq: cseq_num,
                                    channel_id: channel_id.clone(),
                                    stream_key: format!("{}_{}_broadcast", app, device_tag),
                                    media_server_name: "default".to_string(),
                                    from_uri: format!("sip:{}", from_uri),
                                    to_uri: to_uri.clone(),
                                    from_tag: from_tag.clone().unwrap_or_default(),
                                    to_tag: self.to_tag.clone(),
                                    via_branch: via_branch.to_string(),
                                    server_ip: self
                                        .deps
                                        .config
                                        .signaling_server
                                        .rtp_bind_addr
                                        .clone(),
                                    signaling_ip: self
                                        .deps
                                        .config
                                        .signaling_server
                                        .rtp_bind_addr
                                        .clone(),
                                    server_port: port,
                                    transport: TransportType::Tcp,
                                    device_host: device_ip.clone(),
                                    device_port: device_audio_port,
                                    rtp_port: port,
                                    media_transport: session_media_transport,
                                    udp_fallback_used: false,
                                    playback_range: None,
                                    state: SubSessionState::Ok,
                                    retry_count: 0,
                                    max_retries: 3,
                                    device_nated_ip: None,
                                    device_nated_port: None,
                                    node_id: Some(source_node_id.clone()),
                                };

                                {
                                    let mut sessions = self.sessions.write().await;
                                    sessions.push(session);
                                }

                                let event = crate::protocol::event::SignalEvent::AudioTalkReady {
                                    node_id: source_node_id.clone(),
                                };
                                let _ = self.deps.event_publisher.publish(event).await;

                                let response = format!(
                                    "{}\r\n{}",
                                    self.build_sip_response_only_headers_with_to(
                                        200,
                                        "OK",
                                        via_branch,
                                        cseq,
                                        Some(&from_uri),
                                        from_tag.as_deref(),
                                        Some(&to_uri),
                                        None,
                                        Some(&contact_uri),
                                        Some(&call_id),
                                        Some(response_sdp.len())
                                    ),
                                    response_sdp
                                );

                                return (
                                    Some(SignalEvent::AudioBroadcastInvite {
                                        device_id: self.device_id_i64(),
                                        device_tag: Some(device_tag.clone()),
                                        ssrc,
                                        sdp: body.to_string(),
                                    }),
                                    Some(response),
                                );
                            }
                            Err(e) => {
                                tracing::error!(
                                    "[GB28181] Failed to allocate TCP port for broadcast: {}",
                                    e
                                );
                            }
                        }
                    }
                }
                SetupMode::TcpActive => {
                    if let Some(manager) = crate::media::get_rtp_server_manager() {
                        match manager.allocate_tcp_active().await {
                            Ok((port, allocated_ssrc, server)) => {
                                let peer_addr: SocketAddr =
                                    format!("{}:{}", device_ip, device_audio_port)
                                        .parse()
                                        .unwrap_or_else(|_| "0.0.0.0:0".parse().unwrap());

                                let call_id = Self::get_header(headers, "Call-ID")
                                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

                                let transport_ssrc = if ssrc != 0 { ssrc } else { allocated_ssrc };
                                let transport =
                                    crate::media::GB28181BroadcastVoiceTransport::new_tcp_active(
                                        server,
                                        peer_addr,
                                        transport_ssrc,
                                        8,
                                    );

                                let node_id = MediaNodeId::new(
                                    MediaNodeType::GB28181_BROADCAST_VOICE,
                                    &self.device_tag.clone().unwrap_or_default(),
                                    Some(channel_id.clone()),
                                );
                                let node: Arc<dyn MediaNode> =
                                    Arc::new(BasicMediaNode::new(node_id, transport.clone()));

                                node.add_send_chain(
                                    MediaNodeType::WebSocket,
                                    Box::new(SendToReceiversMiddleware::new(
                                        Arc::downgrade(&node),
                                        MediaNodeType::WebSocket,
                                    )),
                                );

                                self.pending_tcp_active
                                    .write()
                                    .await
                                    .insert(call_id.clone(), (transport.clone(), node.clone()));

                                if let Some(mgr) = crate::media::get_media_session_manager() {
                                    let session = mgr.get_or_create(&device_tag);
                                    session.start_broadcast(&channel_id, node.clone());
                                    if let Err(e) = session.add_node(node.clone()) {
                                        tracing::warn!("[GB28181] Failed to add TCP active node to session: {}", e);
                                    } else {
                                    }
                                }

                                let response_sdp = self.build_audio_invite_response_tcp_active(
                                    port,
                                    if ssrc != 0 { ssrc } else { allocated_ssrc },
                                );

                                let session_media_transport = RtpTransport::TcpActive;

                                let to_hdr = Self::get_header(headers, "To").unwrap_or_default();
                                let (to_uri, _) = Self::parse_from_to_uri_and_tag(&to_hdr);
                                let contact_uri = self.platform_contact_uri();
                                let call_id = Self::get_header(headers, "Call-ID")
                                    .unwrap_or_else(|| self.call_id_str());
                                let from_hdr =
                                    Self::get_header(headers, "From").unwrap_or_default();
                                let (from_uri, from_tag) =
                                    Self::parse_from_to_uri_and_tag(&from_hdr);

                                let cseq_num: u32 = cseq
                                    .split_whitespace()
                                    .next()
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(1);

                                let session = SubSession {
                                    call_id: call_id.clone(),
                                    session_type: SessionType::Broadcast,
                                    device_tag: device_tag.clone(),
                                    seq: cseq_num,
                                    channel_id: channel_id.clone(),
                                    stream_key: format!("{}_{}_broadcast", app, device_tag),
                                    media_server_name: "default".to_string(),
                                    from_uri: format!("sip:{}", from_uri),
                                    to_uri: to_uri.clone(),
                                    from_tag: from_tag.clone().unwrap_or_default(),
                                    to_tag: self.to_tag.clone(),
                                    via_branch: via_branch.to_string(),
                                    server_ip: self
                                        .deps
                                        .config
                                        .signaling_server
                                        .rtp_bind_addr
                                        .clone(),
                                    signaling_ip: self
                                        .deps
                                        .config
                                        .signaling_server
                                        .rtp_bind_addr
                                        .clone(),
                                    server_port: port,
                                    transport: TransportType::Tcp,
                                    device_host: device_ip.clone(),
                                    device_port: device_audio_port,
                                    rtp_port: port,
                                    media_transport: session_media_transport,
                                    udp_fallback_used: false,
                                    playback_range: None,
                                    state: SubSessionState::Ok,
                                    retry_count: 0,
                                    max_retries: 3,
                                    device_nated_ip: None,
                                    device_nated_port: None,
                                    node_id: Some(source_node_id.clone()),
                                };

                                {
                                    let mut sessions = self.sessions.write().await;
                                    sessions.push(session);
                                }

                                let response = format!(
                                    "{}\r\n{}",
                                    self.build_sip_response_only_headers_with_to(
                                        200,
                                        "OK",
                                        via_branch,
                                        cseq,
                                        Some(&from_uri),
                                        from_tag.as_deref(),
                                        Some(&to_uri),
                                        None,
                                        Some(&contact_uri),
                                        Some(&call_id),
                                        Some(response_sdp.len())
                                    ),
                                    response_sdp
                                );

                                return (
                                    Some(SignalEvent::AudioBroadcastInvite {
                                        device_id: self.device_id_i64(),
                                        device_tag: Some(device_tag.clone()),
                                        ssrc,
                                        sdp: body.to_string(),
                                    }),
                                    Some(response),
                                );
                            }
                            Err(e) => {
                                tracing::error!(
                                    "[GB28181] Failed to allocate TCP active transport: {}",
                                    e
                                );
                            }
                        }
                    }
                }
            }
        }

        (None, None)
    }

    fn device_tag_str(&self) -> String {
        self.device_tag.clone().unwrap_or_default()
    }

    fn device_id_i64(&self) -> i64 {
        self.device_id.unwrap_or(0)
    }

    fn has_timed_out(&self) -> bool {
        if let Some(timeout_secs) = self.idle_timeout() {
            if let Some(last_msg) = self.last_message_at {
                let elapsed = chrono::Utc::now().signed_duration_since(last_msg);
                return elapsed.num_seconds() as u64 > timeout_secs;
            }
        }
        false
    }
}

impl Gb28181Adapter {
    fn parse_preset_index(token: &str) -> Result<u8> {
        token
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|index| *index > 0)
            .ok_or_else(|| AppError::BadRequest(format!("Invalid GB28181 preset index: {}", token)))
    }

    async fn send_ptz_command(
        &mut self,
        channel_id: &str,
        ptz_cmd: &str,
        command_label: &str,
        device_id: Option<i64>,
        speed: u8,
    ) -> Result<()> {
        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let body = ptz_codec::build_device_control_xml(channel_id, sn, ptz_cmd);
        let message = self.build_ptz_message(channel_id, &body);
        self.send(message.as_bytes()).await?;

        if let Some(id) = device_id {
            let _ = self
                .deps
                .device_lookup
                .log_ptz_control(None, id, command_label, speed, true, None, None)
                .await;
        }

        Ok(())
    }

    fn build_guard_control_xml(device_tag: &str, sn: u32) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Control><CmdType>DeviceControl</CmdType><SN>{}</SN><DeviceID>{}</DeviceID><GuardCmd>SetGuard</GuardCmd></Control>"#,
            sn, device_tag
        )
    }

    /// A device stays disarmed until the platform sends `GuardCmd SetGuard`,
    /// and disarmed devices do not push alarm NOTIFY messages.
    async fn arm_device_guard(&mut self) -> Result<()> {
        let device_tag = self.device_tag_str();
        if device_tag.is_empty() {
            return Err(AppError::Internal("device tag missing".to_string()));
        }
        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let body = Self::build_guard_control_xml(&device_tag, sn);
        let message = self.build_ptz_message(&device_tag, &body);
        self.send(message.as_bytes()).await
    }

    fn build_alarm_subscribe_request(
        &self,
        device_tag: &str,
        device_host: &str,
        device_port: u16,
        call_id: &str,
        from_tag: &str,
        to_tag: Option<&str>,
        cseq: u32,
        expires: u32,
    ) -> String {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"GB2312\"?>\r\n\
             <Query>\r\n\
             <CmdType>Alarm</CmdType>\r\n\
             <SN>{sn}</SN>\r\n\
             <DeviceID>{device_tag}</DeviceID>\r\n\
             </Query>",
            sn = cseq,
            device_tag = device_tag
        );

        let server_port = match self.transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        let server_ip = &self.deps.config.signaling_server.bind_ip;
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let branch = format!(
            "z9hG4bK{}",
            uuid::Uuid::new_v4().to_string().replace("-", "")
        );
        let via = format!(
            "SIP/2.0/{} {server_ip}:{server_port};branch={branch};rport",
            if self.transport == TransportType::Tcp {
                "TCP"
            } else {
                "UDP"
            }
        );
        let from_uri = format!("{server_gb_id}@{server_ip}:{server_port}");
        let to_uri = format!("{device_tag}@{device_host}:{device_port}");
        let to_header = match to_tag {
            Some(tag) => format!("<sip:{to_uri}>;tag={tag}"),
            None => format!("<sip:{to_uri}>"),
        };
        let contact = self.platform_contact_uri();

        format!(
            "SUBSCRIBE sip:{to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             Max-Forwards: 70\r\n\
             From: <sip:{from_uri}>;domain={server_gb_domain};tag={from_tag}\r\n\
             To: {to_header}\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {cseq} SUBSCRIBE\r\n\
             Contact: <{contact}>\r\n\
             Event: presence\r\n\
             Accept: Application/MANSCDP+xml\r\n\
             Expires: {expires}\r\n\
             User-Agent: {user_agent}\r\n\
             Content-Type: Application/MANSCDP+xml\r\n\
             Content-Length: {content_len}\r\n\
             \r\n\
             {body}",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            server_gb_domain = server_gb_domain,
            from_tag = from_tag,
            to_header = to_header,
            contact = contact,
            call_id = call_id,
            cseq = cseq,
            expires = expires,
            user_agent = GB28181_USER_AGENT,
            content_len = body.len(),
            body = body
        )
    }

    /// Subscribe to the alarm event of the device.
    ///
    /// GB28181 alarm subscriptions use `Event: presence` together with an
    /// `Alarm` query body; the device answers with `NOTIFY` messages that carry
    /// an `Alarm` notification body.
    ///
    /// The subscription is addressed to the alarm channel (type code 134) when
    /// the device catalog advertises one, and to the device id otherwise.
    async fn subscribe_alarm(&mut self) -> Result<()> {
        let device_tag = self.device_tag_str();
        if device_tag.is_empty() {
            return Err(AppError::Internal("device tag missing".to_string()));
        }

        let device = self
            .deps
            .device_lookup
            .find_by_tag(&device_tag)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", device_tag)))?;

        let target = self.alarm_subscribe_target();
        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let expires = DEFAULT_ALARM_SUBSCRIBE_EXPIRES;

        let request = self.build_alarm_subscribe_request(
            &target,
            &device.host,
            device.port,
            &call_id,
            &from_tag,
            None,
            sn,
            expires,
        );
        self.send(request.as_bytes()).await?;

        let subscription = Subscription {
            event_type: "alarm".to_string(),
            expires,
            created_at: chrono::Utc::now(),
            direction: SubscriptionDirection::Outbound,
            call_id,
            from_tag: Some(from_tag),
            to_tag: None,
            cseq: sn,
            remote_host: device.host.clone(),
            remote_port: device.port,
        };
        let key = Self::subscription_key(
            SubscriptionDirection::Outbound,
            self.device_id_i64(),
            "alarm",
        );
        let mut subs = self.subscriptions.write().await;
        subs.retain(|_, sub| {
            !(sub.direction == SubscriptionDirection::Outbound && sub.event_type == "alarm")
        });
        subs.insert(key, subscription);
        Ok(())
    }

    /// The alarm channel (type code 134) advertised by the device catalog.
    fn alarm_channel_of(channels: &[CatalogChannel]) -> Option<String> {        channels
            .iter()
            .find(|c| c.is_alarm_channel())
            .map(|c| c.device_id.clone())
    }

    /// Whether the alarm subscription has to be established for a catalog that
    /// advertises `detected`: either the alarm channel changed, or the previous
    /// subscription is gone (the device terminated it).
    fn alarm_subscription_needed(
        current: Option<&str>,
        detected: &str,
        has_subscription: bool,
    ) -> bool {
        current != Some(detected) || !has_subscription
    }

    /// Channel the alarm subscription is addressed to.
    fn alarm_subscribe_target(&self) -> String {
        self.alarm_channel_tag
            .clone()
            .unwrap_or_else(|| self.device_tag_str())
    }

    /// Identifies the device behind an inbound request that arrived before the
    /// REGISTER of that flow was processed.
    ///
    /// An alarm notification may reach the platform on a flow the device has
    /// not registered on yet (a new TCP connection, or the UDP flow of a
    /// device that registered over TCP). Without the device tag the alarm
    /// would be filed under device 0.
    async fn resolve_device_identity(&mut self, headers: &[(String, String)]) {
        if self.device_tag.is_some() {
            return;
        }
        let tag = Self::get_header(headers, "From")
            .map(|v| Self::parse_sip_uri(&v))
            .filter(|v| !v.is_empty() && v != "unknown");
        let Some(tag) = tag else {
            return;
        };
        self.device_tag = Some(tag.clone());
        if let Some(device) = self.deps.device_lookup.find_by_tag(&tag).await {
            self.device_id = Some(device.id);
        }
    }

    /// Refresh the platform side subscriptions that reached half of their lifetime.
    pub async fn refresh_expiring_subscriptions(&mut self) -> usize {
        let now = chrono::Utc::now();
        let due = {
            let subs = self.subscriptions.read().await;
            Self::due_subscriptions(&subs, now)
        };
        if due.is_empty() {
            return 0;
        }

        let device_tag = self.device_tag_str();
        let mut refreshed = 0;
        for (key, sub) in due {
            let Some(from_tag) = sub.from_tag.clone() else {
                continue;
            };
            if sub.remote_host.is_empty() || sub.remote_port == 0 {
                continue;
            }
            let cseq = sub.cseq + 1;
            let request = self.build_alarm_subscribe_request(
                &self.alarm_subscribe_target(),
                &sub.remote_host,
                sub.remote_port,
                &sub.call_id,
                &from_tag,
                sub.to_tag.as_deref(),
                cseq,
                sub.expires,
            );
            match self.send(request.as_bytes()).await {
                Ok(()) => {
                    let mut subs = self.subscriptions.write().await;
                    if let Some(entry) = subs.get_mut(&key) {
                        entry.created_at = now;
                        entry.cseq = cseq;
                    }
                    refreshed += 1;
                }
                Err(e) => {
                    tracing::warn!(
                        "[GB28181] Failed to refresh subscription {} for {}: {}",
                        key,
                        device_tag,
                        e
                    );
                }
            }
        }
        refreshed
    }

    /// Whether a body looks like an alarm report, even when it does not match
    /// the format [`Self::parse_alarm_event`] understands.
    fn looks_like_alarm(body: &str) -> bool {
        body.contains("Alarm") || body.contains("alarm")
    }

    /// Single line excerpt of a body, for log messages.
    fn body_summary(body: &str) -> String {
        let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.len() > 400 {
            format!("{}...", &flat[..400])
        } else {
            flat
        }
    }

    fn parse_alarm_event(&self, body: &str) -> Option<SignalEvent> {
        if !(body.contains("<CmdType>Alarm</CmdType>")
            || body.contains("<AlarmNotify>")
            || body.contains("<Alarm>"))
        {
            return None;
        }

        let alarm_method =
            Self::parse_xml_field(body, "AlarmMethod").and_then(|v| v.parse::<i32>().ok());
        let alarm_type = Self::normalize_alarm_type(
            alarm_method,
            Self::parse_xml_field(body, "AlarmType").as_deref(),
        );
        let timestamp = Self::parse_alarm_time(body);
        let channel_tag = self.parse_alarm_channel(body);
        let alarm_priority =
            Self::parse_xml_field(body, "AlarmPriority").and_then(|v| v.parse::<i32>().ok());

        let status = Self::parse_xml_field(body, "AlarmStatus").map(|s| s.to_ascii_lowercase());
        if matches!(status.as_deref(), Some("end")) {
            let device_tag = self
                .device_tag
                .clone()
                .or_else(|| Self::parse_xml_field(body, "DeviceID"))
                .unwrap_or_default();
            return Some(SignalEvent::AlarmRecovered {
                device_id: self.device_id_i64().to_string(),
                device_tag,
                channel_tag,
                alarm_type,
                timestamp,
            });
        }

        let alarm_msg = Self::parse_xml_field(body, "AlarmDescription").unwrap_or_default();
        let alarm_id = Self::parse_xml_field(body, "AlarmID");
        Some(SignalEvent::Alarm {
            device_id: self.device_id_i64().to_string(),
            device_tag: self.device_tag.clone(),
            channel_tag,
            alarm_type,
            alarm_method,
            alarm_priority,
            message: alarm_msg,
            alarm_id,
            timestamp,
        })
    }

    /// Translates the numeric GB28181 AlarmType into the semantic names the
    /// platform and recording policies use. The meaning depends on AlarmMethod.
    fn normalize_alarm_type(method: Option<i32>, raw: Option<&str>) -> String {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return match method {
                Some(2) => "external".to_string(),
                _ => "unknown".to_string(),
            };
        };

        match raw.to_ascii_lowercase().as_str() {
            "motion" | "motiondetect" | "motiondetection" | "vmd" => return "motion".to_string(),
            "videoloss" => return "video_loss".to_string(),
            "tamperdetect" | "tamper" => return "tamper".to_string(),
            "external" | "alarmin" => return "external".to_string(),
            _ => {}
        }

        let Ok(code) = raw.parse::<i32>() else {
            return raw.to_string();
        };
        let mapped = match (method, code) {
            (Some(5), 1) => "manual_video",
            (Some(5), 2) => "motion",
            (Some(5), 3) => "left_object",
            (Some(5), 4) => "object_removal",
            (Some(5), 5) => "tripwire",
            (Some(5), 6) => "intrusion",
            (Some(5), 7) => "retrograde",
            (Some(5), 8) => "loitering",
            (Some(5), 9) => "traffic",
            (Some(5), 10) => "density",
            (Some(5), 11) => "video_abnormal",
            (Some(5), 12) => "fast_move",
            (Some(5), 13) => "occlusion",
            (Some(2), 1) => "video_loss",
            (Some(2), 2) => "device_tamper",
            (Some(2), 3) => "disk_full",
            (Some(2), 4) => "high_temp",
            (Some(2), 5) => "low_temp",
            (Some(6), 1) => "disk_fault",
            (Some(6), 2) => "fan_fault",
            _ => return raw.to_string(),
        };
        mapped.to_string()
    }

    fn parse_alarm_time(body: &str) -> DateTime<Utc> {
        use chrono::{Local, NaiveDateTime, TimeZone};

        let Some(raw) = Self::parse_xml_field(body, "AlarmTime") else {
            return Utc::now();
        };

        if let Ok(parsed) = DateTime::parse_from_rfc3339(&raw) {
            return parsed.with_timezone(&Utc);
        }

        for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
            if let Ok(naive) = NaiveDateTime::parse_from_str(&raw, fmt) {
                if let Some(local) = Local.from_local_datetime(&naive).earliest() {
                    return local.with_timezone(&Utc);
                }
            }
        }

        Utc::now()
    }

    fn parse_alarm_channel(&self, body: &str) -> Option<String> {
        if let Some(channel) = Self::parse_xml_field(body, "ChannelID") {
            return Some(channel);
        }

        Self::parse_xml_field(body, "DeviceID")
    }

    fn subscription_needs_refresh(sub: &Subscription, now: chrono::DateTime<chrono::Utc>) -> bool {
        if sub.direction != SubscriptionDirection::Outbound || sub.expires == 0 {
            return false;
        }
        let age = now.signed_duration_since(sub.created_at).num_seconds();
        age >= 0 && age as u64 >= (sub.expires as u64 / 2)
    }

    fn subscription_key(
        direction: SubscriptionDirection,
        device_id: i64,
        event_type: &str,
    ) -> String {
        let prefix = match direction {
            SubscriptionDirection::Inbound => "in",
            SubscriptionDirection::Outbound => "out",
        };
        format!("{}:{}:{}", prefix, device_id, event_type)
    }

    fn apply_subscribe_response(
        subs: &mut HashMap<String, Subscription>,
        call_id: &str,
        to_tag: &str,
    ) {
        for sub in subs.values_mut() {
            if sub.direction == SubscriptionDirection::Outbound && sub.call_id == call_id {
                sub.to_tag = Some(to_tag.to_string());
            }
        }
    }

    fn due_subscriptions(
        subs: &HashMap<String, Subscription>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<(String, Subscription)> {
        subs.iter()
            .filter(|(_, sub)| Self::subscription_needs_refresh(sub, now))
            .map(|(key, sub)| (key.clone(), sub.clone()))
            .collect()
    }

    /// Sends the INVITE that asks the device for the media stream.
    /// `forced_media_transport` overrides the transport of the media link, it is
    /// used when the device turns out to be unable to push over the negotiated
    /// transport.
    async fn start_with_transport(
        &mut self,
        device_tag: &str,
        channel_tag: &str,
        forced_media_transport: Option<RtpTransport>,
    ) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(device_tag)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", device_tag)))?;

        let transport = self.signaling_transport();
        let media_transport = forced_media_transport.unwrap_or_else(|| {
            Self::resolve_media_transport(device.stream_config.as_ref(), transport)
        });

        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let branch = format!("z9hG4bK{}", &call_id[..7]);
        let server_port = match transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let _server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let channel_id = if channel_tag.is_empty() {
            device_tag.to_string()
        } else {
            channel_tag.to_string()
        };
        let ssrc = Self::gb28181_ssrc(&channel_id);
        let stream_key = format!("{}_{}", device_tag, channel_id);
        let (rtp_port, server_ip, media_server_name) = self
            .alloc_rtp_port(
                &stream_key,
                device.media_server_tag.as_deref(),
                media_transport,
            )
            .await?;
        let device_host = device.host.clone();
        let device_port = device.port;

        let local_ip = if let Some(ref local) = self.local_addr {
            local.ip().to_string()
        } else if let Some(ref ext_ip) = self.deps.config.signaling_server.external_ip {
            ext_ip.clone()
        } else if let Some(ref detected) = crate::protocol::gb28181::detect_local_ip(&device_host) {
            detected.clone()
        } else {
            self.remote_addr
                .map(|a| a.ip().to_string())
                .unwrap_or_else(|| "127.0.0.1".to_string())
        };

        let via = Self::signaling_via(transport, &local_ip, server_port, &branch);

        let sdp = self.build_sdp(
            &server_gb_id,
            &server_ip,
            rtp_port,
            &ssrc,
            device.stream_config.as_ref(),
            None,
            None,
            media_transport,
        );
        let sdp_len = sdp.len();

        let to_uri = format!("{}@{}:{}", channel_id, device_host, device_port);

        let from_uri = format!("{}@{}:{}", server_gb_id, local_ip, server_port);

        let subject = format!(
            "{}:0,{}:0",
            Self::truncate_20(&channel_id),
            Self::truncate_20(server_gb_id)
        );

        let session = SubSession {
            call_id: call_id.clone(),
            session_type: SessionType::Play,
            device_tag: device_tag.to_string(),
            seq: sn,
            channel_id: channel_id.clone(),
            stream_key: stream_key.clone(),
            media_server_name: media_server_name.clone(),
            from_uri: from_uri.clone(),
            to_uri: to_uri.clone(),
            from_tag: from_tag.clone(),
            to_tag: None,
            via_branch: branch.clone(),
            server_ip: server_ip.clone(),
            signaling_ip: local_ip.clone(),
            server_port,
            transport: transport,
            device_host: device_host.clone(),
            device_port,
            rtp_port,
            media_transport,
            udp_fallback_used: forced_media_transport.is_some(),
            playback_range: None,
            state: SubSessionState::Pending,
            retry_count: 0,
            max_retries: 3,
            device_nated_ip: None,
            device_nated_port: None,
            node_id: None,
        };

        let old_session = {
            let sessions = &mut *self.sessions.write().await;
            let idx = sessions.iter().position(|s| {
                s.channel_id == session.channel_id && s.device_tag == session.device_tag
            });
            if let Some(idx) = idx {
                let old = sessions.remove(idx);
                if old.state == SubSessionState::Ok {
                    if let Some(app) = self.get_device_app(&old.channel_id).await {
                        let _ = self
                            .deps
                            .stream_manager
                            .stop_stream(&app, &old.stream_key)
                            .await;
                    }
                }
                Some(old)
            } else {
                None
            }
        };
        let _ = old_session;
        self.sessions.write().await.push(session);

        let invite = format!(
            "INVITE sip:{to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{from_uri}>;tag={from_tag}\r\n\
             To: <sip:{to_uri}>\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {sn} INVITE\r\n\
             Contact: <{contact}>\r\n\
             User-Agent: {user_agent}\r\n\
             Subject: {subject}\r\n\
             Content-Type: application/sdp\r\n\
             Content-Length: {sdp_len}\r\n\
             \r\n\
             {sdp}",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            from_tag = from_tag,
            contact = self.platform_contact_uri(),
            call_id = call_id,
            sn = sn,
            subject = subject,
            sdp_len = sdp_len,
            sdp = sdp,
            user_agent = GB28181_USER_AGENT
        );

        self.send(invite.as_bytes()).await?;

        Ok(())
    }

    /// Sends the INVITE that asks the device for a recording. It works like
    /// [`Self::start_with_transport`], the transport of the media link can be
    /// forced when the device cannot push over the negotiated transport.
    async fn start_playback_with_transport(
        &mut self,
        device_tag: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
        forced_media_transport: Option<RtpTransport>,
    ) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(device_tag)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", device_tag)))?;

        let transport = self.signaling_transport();
        let media_transport = forced_media_transport.unwrap_or_else(|| {
            Self::resolve_media_transport(device.stream_config.as_ref(), transport)
        });

        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let branch = format!("z9hG4bK{}", &call_id[..7]);
        let server_port = match transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let _server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let channel_id = device_tag.to_string();
        let ssrc = Self::gb28181_ssrc(&channel_id);
        let stream_key = format!("{}_{}", device_tag, channel_id);
        let (rtp_port, server_ip, media_server_name) = self
            .alloc_rtp_port(
                &stream_key,
                device.media_server_tag.as_deref(),
                media_transport,
            )
            .await?;
        let device_host = device.host.clone();
        let device_port = device.port;

        let local_ip = if let Some(ref local) = self.local_addr {
            local.ip().to_string()
        } else if let Some(ref ext_ip) = self.deps.config.signaling_server.external_ip {
            ext_ip.clone()
        } else if let Some(ref detected) = crate::protocol::gb28181::detect_local_ip(&device_host) {
            detected.clone()
        } else {
            self.remote_addr
                .map(|a| a.ip().to_string())
                .unwrap_or_else(|| "127.0.0.1".to_string())
        };

        let via = Self::signaling_via(transport, &local_ip, server_port, &branch);

        let sdp = self.build_sdp(
            &server_gb_id,
            &server_ip,
            rtp_port,
            &ssrc,
            device.stream_config.as_ref(),
            Some(start_time),
            Some(end_time),
            media_transport,
        );
        let sdp_len = sdp.len();
        let to_uri = format!("{}@{}:{}", channel_id, device_host, device_port);
        let from_uri = format!("{}@{}:{}", server_gb_id, local_ip, server_port);
        let start_ntp = Self::datetime_to_ntp_string(start_time);
        let end_ntp = Self::datetime_to_ntp_string(end_time);
        let subject = format!(
            "{}:{}:{},{}",
            Self::truncate_20(&channel_id),
            Self::truncate_20(server_gb_id),
            start_ntp,
            end_ntp
        );

        let session = SubSession {
            call_id: call_id.clone(),
            session_type: SessionType::Playback,
            device_tag: device_tag.to_string(),
            seq: sn,
            channel_id: channel_id.clone(),
            stream_key: stream_key.clone(),
            media_server_name: media_server_name.clone(),
            from_uri: from_uri.clone(),
            to_uri: to_uri.clone(),
            from_tag: from_tag.clone(),
            to_tag: None,
            via_branch: branch.clone(),
            server_ip: server_ip.clone(),
            signaling_ip: local_ip.clone(),
            server_port,
            transport: transport,
            device_host: device_host.clone(),
            device_port,
            rtp_port,
            media_transport,
            udp_fallback_used: forced_media_transport.is_some(),
            playback_range: Some((start_time, end_time)),
            state: SubSessionState::Pending,
            retry_count: 0,
            max_retries: 3,
            device_nated_ip: None,
            device_nated_port: None,
            node_id: None,
        };

        let old_session = {
            let sessions = &mut *self.sessions.write().await;
            let idx = sessions.iter().position(|s| {
                s.channel_id == session.channel_id && s.device_tag == session.device_tag
            });
            if let Some(idx) = idx {
                let old = sessions.remove(idx);
                if old.state == SubSessionState::Ok {
                    if let Some(app) = self.get_device_app(&old.channel_id).await {
                        let _ = self
                            .deps
                            .stream_manager
                            .stop_stream(&app, &old.stream_key)
                            .await;
                    }
                }
                Some(old)
            } else {
                None
            }
        };
        let _ = old_session;
        self.sessions.write().await.push(session);

        let invite = format!(
            "INVITE sip:{to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{from_uri}>;tag={from_tag}\r\n\
             To: <sip:{to_uri}>\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {sn} INVITE\r\n\
             Contact: <{contact}>\r\n\
             User-Agent: {user_agent}\r\n\
             Subject: {subject}\r\n\
             Content-Type: application/sdp\r\n\
             Content-Length: {sdp_len}\r\n\
             \r\n\
             {sdp}",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            from_tag = from_tag,
            contact = self.platform_contact_uri(),
            call_id = call_id,
            sn = sn,
            subject = subject,
            sdp_len = sdp_len,
            sdp = sdp,
            user_agent = GB28181_USER_AGENT
        );

        self.send(invite.as_bytes()).await?;

        Ok(())
    }
}

#[async_trait]
impl SignalAdapter for Gb28181Adapter {
    async fn parse(&mut self, data: &[u8]) -> Result<Vec<SignalEvent>> {
        self.recv_buffer.append(data);

        const MAX_BUFFER_SIZE: usize = 1024 * 1024;
        if self.recv_buffer.len() > MAX_BUFFER_SIZE {
            tracing::error!(
                "[GB28181] Buffer overflow, clearing. Device: {:?}",
                self.device_tag
            );
            self.recv_buffer.clear();
            return Ok(Vec::new());
        }

        let mut events = Vec::new();

        loop {
            let (sip_msg, _consumed, raw_message) = match self.recv_buffer.next_message_with_raw() {
                Some((msg, len, raw)) => (msg, len, raw),
                None => break,
            };

            sip_log::log_received(self.remote_addr, self.local_addr, &raw_message);

            self.last_message_at = Some(chrono::Utc::now());

            if let Some(ref via) = sip_msg.headers.via {
                let via_transport = via.transport.to_uppercase();
                if via_transport == "TCP" && self.transport == TransportType::Udp {
                    self.transport = TransportType::Tcp;
                }
            }

            let (first_line, headers, body) = sip_msg.to_old_format();

            let (event, response) = if first_line.starts_with("SIP/2.0") {
                self.handle_sip_response(&first_line, &headers, &body).await
            } else if first_line.starts_with("REGISTER") {
                self.handle_register(&headers, &body).await
            } else if first_line.starts_with("MESSAGE") {
                self.handle_message(&headers, &body).await
            } else if first_line.starts_with("BYE") {
                self.handle_bye(&headers).await
            } else if first_line.starts_with("ACK") {
                self.handle_ack(&headers).await
            } else if first_line.starts_with("OPTIONS") {
                let resp = self.handle_options(&headers);
                (None, resp)
            } else if first_line.starts_with("SUBSCRIBE") {
                self.handle_subscribe(&headers, &body).await
            } else if first_line.starts_with("NOTIFY") {
                self.handle_notify(&headers, &body).await
            } else if first_line.starts_with("INVITE") {
                if body.contains("m=audio") && !body.contains("m=video") {
                    let via_branch = Self::parse_via_branch(&headers);
                    let cseq = Self::parse_cseq_line(&headers);
                    self.handle_audio_invite_from_device(
                        &headers,
                        &body,
                        &first_line,
                        &via_branch,
                        &cseq,
                    )
                    .await
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };

            if let Some(resp) = &response {
                let _peer_info = if self.write.is_some() {
                    format!("TCP (transport={:?})", self.transport)
                } else {
                    format!(
                        "UDP ({})",
                        self.udp_peer
                            .map(|a| a.to_string())
                            .unwrap_or_else(|| "unknown".to_string())
                    )
                };
                if let Err(e) = self.send(resp.as_bytes()).await {
                    tracing::error!("[GB28181] Failed to send response: {}", e);
                }
            }

            if let Some(evt) = event {
                events.push(evt);
            }
        }

        Ok(events)
    }

    async fn on_connected(&mut self, addr: SocketAddr) -> Result<()> {
        self.remote_addr = Some(addr);
        Ok(())
    }

    /// The local address of the transport, it is part of the SIP log.
    async fn set_local_addr(&mut self, addr: SocketAddr) -> Result<()> {
        self.local_addr = Some(addr);
        Ok(())
    }

    async fn on_disconnected(&mut self) -> Result<()> {
        let device_tag = self.device_tag_str();
        if !device_tag.is_empty() {
            let sessions: Vec<SubSession> = self.sessions.read().await.iter().cloned().collect();
            for session in &sessions {
                if let Err(e) = self.send_bye_to_session(session).await {
                    tracing::warn!(
                        "[GB28181] Failed to send BYE to {}:{}",
                        session.device_host,
                        e
                    );
                }
            }

            if let Some(ref name) = self.event_handler_name {
                registry().infra.event_bus.off(name);
            }
            let _ = self
                .deps
                .device_lookup
                .set_offline(&device_tag, Some("Connection closed"))
                .await;

            if let Err(e) = self
                .deps
                .stream_manager
                .stop_streams_by_device(&device_tag)
                .await
            {
                tracing::warn!(
                    "[GB28181] on_disconnected: failed to stop streams for device {}: {}",
                    device_tag,
                    e
                );
            }

            self.sessions.write().await.clear();
            self.pending_tcp_active.write().await.clear();
        }
        if let Some(ref dt) = self.device_tag {
            (self.unregister_fn)(dt.clone());
        }
        Ok(())
    }

    async fn send(&mut self, data: &[u8]) -> Result<()> {
        let raw_message = String::from_utf8_lossy(data);

        if let Some(ref write_arc) = self.write {
            sip_log::log_sent(self.remote_addr, &raw_message);
            let mut write = write_arc.write().await;
            write
                .write_all(data)
                .await
                .map_err(|e| AppError::Internal(format!("TCP write: {}", e)))?;
            let _ = write.flush().await;
            return Ok(());
        }
        if let Some(ref addr) = self.udp_peer {
            sip_log::log_sent(Some(*addr), &raw_message);
            if let Some(sender) = super::get_udp_sender() {
                if let Err(e) = sender.send_to(data, *addr).await {
                    tracing::error!("[GB28181] UDP send failed to {}: {}", addr, e);
                    return Err(AppError::Internal(format!("UDP send: {}", e)));
                }
            } else {
                tracing::warn!("[GB28181] UDP sender not initialized");
                return Err(AppError::Internal("UDP sender not initialized".to_string()));
            }
        } else {
            tracing::warn!("[GB28181] UDP peer not set, cannot send response");
            return Err(AppError::Internal("UDP peer not set".to_string()));
        }
        Ok(())
    }

    fn protocol_type(&self) -> ProtocolType {
        ProtocolType::Gb28181
    }
    fn name(&self) -> &'static str {
        "GB28181"
    }
    fn keepalive(&self) -> bool {
        true
    }
    fn idle_timeout(&self) -> Option<u64> {
        Some(300)
    }

    fn set_tcp_write(&mut self, write: OwnedWriteHalf) {
        self.write = Some(Arc::new(tokio::sync::RwLock::new(write)));
        if self.transport == TransportType::Udp {
            self.transport = TransportType::Tcp;
        }
    }

    async fn set_udp_peer(&mut self, addr: SocketAddr) -> Result<()> {
        self.udp_peer = Some(addr);
        self.transport = TransportType::Udp;
        Ok(())
    }

    fn set_adapter_entry(&mut self, entry: crate::protocol::adapter_manager::AdapterEntry) {
        self.adapter_entry = Some(entry);
    }

    async fn start(&mut self, device_tag: &str, channel_tag: &str) -> Result<()> {
        self.start_with_transport(device_tag, channel_tag, None)
            .await
    }

    async fn start_playback(
        &mut self,
        device_tag: &str,
        start_time: DateTime<Utc>,
        end_time: DateTime<Utc>,
    ) -> Result<()> {
        self.start_playback_with_transport(device_tag, start_time, end_time, None)
            .await
    }

    async fn ptz_control(
        &mut self,
        channel_id: &str,
        command: &crate::protocol::event::PtzCommand,
        speed: Option<u8>,
        _profile_token: Option<&str>,
    ) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(channel_id)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", channel_id)))?;
        let device_id = Some(device.id);
        let spd = speed.unwrap_or(50);
        let speed_byte = ptz_codec::speed_from_percent(spd);

        match command {
            PtzCommand::ContinuousMove { pan, tilt, zoom } => {
                let ptz_cmd = if pan.abs() < 0.01 && tilt.abs() < 0.01 && zoom.abs() < 0.01 {
                    ptz_codec::encode_direction("stop", 0)
                } else {
                    ptz_codec::encode_compound(*pan, *tilt, *zoom)
                };
                self.send_ptz_command(channel_id, &ptz_cmd, "continuous_move", device_id, spd)
                    .await?;
            }
            PtzCommand::Stop => {
                let ptz_cmd = ptz_codec::encode_direction("stop", 0);
                self.send_ptz_command(channel_id, &ptz_cmd, "stop", device_id, 0)
                    .await?;
            }
            PtzCommand::Up
            | PtzCommand::Down
            | PtzCommand::Left
            | PtzCommand::Right
            | PtzCommand::ZoomIn
            | PtzCommand::ZoomOut
            | PtzCommand::FocusIn
            | PtzCommand::FocusOut
            | PtzCommand::IrisIn
            | PtzCommand::IrisOut => {
                let (direction, label) = match command {
                    PtzCommand::Up => ("up", "up"),
                    PtzCommand::Down => ("down", "down"),
                    PtzCommand::Left => ("left", "left"),
                    PtzCommand::Right => ("right", "right"),
                    PtzCommand::ZoomIn => ("zoom_in", "zoom_in"),
                    PtzCommand::ZoomOut => ("zoom_out", "zoom_out"),
                    PtzCommand::FocusIn => ("focus_near", "focus_in"),
                    PtzCommand::FocusOut => ("focus_far", "focus_out"),
                    PtzCommand::IrisIn => ("iris_open", "iris_in"),
                    PtzCommand::IrisOut => ("iris_close", "iris_out"),
                    _ => unreachable!(),
                };
                let ptz_cmd = ptz_codec::encode_direction(direction, speed_byte);
                self.send_ptz_command(channel_id, &ptz_cmd, label, device_id, spd)
                    .await?;
            }
            PtzCommand::GotoPreset { preset_token } => {
                let index = Self::parse_preset_index(preset_token)?;
                let ptz_cmd = ptz_codec::encode_preset(ptz_codec::PresetAction::Call, index);
                self.send_ptz_command(channel_id, &ptz_cmd, "goto_preset", device_id, 0)
                    .await?;
            }
            PtzCommand::SetPreset { preset_index, .. } => {
                let index = preset_index.ok_or_else(|| {
                    AppError::BadRequest(
                        "Missing numeric preset_index for GB28181 SetPreset".to_string(),
                    )
                })?;
                let ptz_cmd = ptz_codec::encode_preset(ptz_codec::PresetAction::Set, index);
                self.send_ptz_command(channel_id, &ptz_cmd, "set_preset", device_id, 0)
                    .await?;
            }
            PtzCommand::RemovePreset { preset_token } => {
                let index = Self::parse_preset_index(preset_token)?;
                let ptz_cmd = ptz_codec::encode_preset(ptz_codec::PresetAction::Remove, index);
                self.send_ptz_command(channel_id, &ptz_cmd, "remove_preset", device_id, 0)
                    .await?;
            }
            PtzCommand::AbsoluteMove { .. } | PtzCommand::RelativeMove { .. } => {
                return Err(AppError::BadRequest(
                    "GB28181 does not support absolute/relative PTZ move".to_string(),
                ));
            }
        }
        Ok(())
    }

    async fn send_notify(
        &mut self,
        device_tag: &str,
        event_type: &str,
        content: &str,
    ) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(device_tag)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", device_tag)))?;

        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let to_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let branch = format!("z9hG4bK{}", &call_id[..7]);
        let server_port = match self.transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        let server_ip = &self.deps.config.signaling_server.bind_ip;
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let device_host = device.host.clone();
        let device_port = device.port;

        let via = if self.transport == TransportType::Tcp {
            format!("SIP/2.0/TCP {server_ip}:{server_port};branch={branch};rport")
        } else {
            format!("SIP/2.0/UDP {server_ip}:{server_port};branch={branch};rport")
        };

        let from_uri = format!("{}@{}:{}", server_gb_id, server_ip, server_port);
        let to_uri = format!("{}@{}:{}", device_tag, device_host, device_port);

        let notify = format!(
            "NOTIFY sip:{to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{from_uri}>;domain={server_gb_domain};tag={from_tag}\r\n\
             To: <sip:{to_uri}>;tag={to_tag}\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {sn} NOTIFY\r\n\
             Contact: <{contact}>\r\n\
             User-Agent: {user_agent}\r\n\
             Event: {event_type}\r\n\
             Content-Type: Application/MANSCDP+xml\r\n\
             Content-Length: {content_len}\r\n\
             \r\n\
             {content}",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            server_gb_domain = server_gb_domain,
            from_tag = from_tag,
            to_tag = to_tag,
            contact = self.platform_contact_uri(),
            call_id = call_id,
            sn = sn,
            event_type = event_type,
            content_len = content.len(),
            content = content,
            user_agent = GB28181_USER_AGENT
        );

        self.send(notify.as_bytes()).await?;
        Ok(())
    }

    async fn cleanup_expired_subscriptions(&self) -> usize {
        Gb28181Adapter::cleanup_expired_subscriptions(self).await
    }

    async fn refresh_expiring_subscriptions(&mut self) -> usize {
        Gb28181Adapter::refresh_expiring_subscriptions(self).await
    }

    async fn start_audio_talk_internal(
        &mut self,
        device_tag: &str,
        node_id: MediaNodeId,
    ) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(device_tag)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", device_tag)))?;

        let device_ip = device.host.clone();
        let device_audio_port = device.port;
        let channel_tag = device_tag.to_string();

        let transport = self.signaling_transport();

        let stream_key = format!("{}_{}_audio", device_tag, channel_tag);
        let (platform_audio_port, _, _) = self
            .alloc_rtp_port(
                &stream_key,
                device.media_server_tag.as_deref(),
                RtpTransport::Udp,
            )
            .await?;

        self.start_audio_talk(
            device_tag,
            &channel_tag,
            &device_ip,
            device_audio_port,
            platform_audio_port,
            transport,
            node_id,
        )
        .await
    }

    async fn stop_audio_talk_internal(&mut self, node_id: MediaNodeId) -> Result<()> {
        let device_tag = self.device_tag_str();
        if device_tag.is_empty() {
            return Ok(());
        }

        let manager = match crate::media::get_media_session_manager() {
            Some(m) => m,
            None => return Ok(()),
        };

        {
            let sessions = self.sessions.read().await;
            if let Some(session) = sessions
                .iter()
                .find(|s| s.device_tag == device_tag && s.session_type == SessionType::Broadcast)
            {
                if let Err(e) = self.send_bye_to_session(session).await {
                    tracing::warn!("[GB28181] Failed to send BYE: {}", e);
                }
            }
        }

        if let Some(session) = manager.get(&device_tag) {
            let _removed = session.remove_and_stop_node(&node_id).await;
        }

        Ok(())
    }
}

impl Gb28181Adapter {
    async fn send_unregister(&mut self, device_id: &str) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(device_id)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", device_id)))?;

        let sn = self.seq.fetch_add(1, Ordering::SeqCst);
        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let branch = format!("z9hG4bK{}", &call_id[..7]);
        let server_port = match self.transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };
        let server_ip = &self.deps.config.signaling_server.bind_ip;
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let device_host = device.host.clone();
        let device_port = device.port;

        let via = if self.transport == TransportType::Tcp {
            format!("SIP/2.0/TCP {server_ip}:{server_port};branch={branch};rport")
        } else {
            format!("SIP/2.0/UDP {server_ip}:{server_port};branch={branch};rport")
        };

        let from_uri = format!("{}@{}:{}", server_gb_id, server_ip, server_port);
        let to_uri = format!("{}@{}:{}", device_id, device_host, device_port);

        let register = format!(
            "REGISTER sip:{to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{from_uri}>;domain={server_gb_domain};tag={from_tag}\r\n\
             To: <sip:{to_uri}>\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {sn} REGISTER\r\n\
             Contact: <{contact}>\r\n\
             User-Agent: {user_agent}\r\n\
             Expires: 0\r\n\
             Content-Length: 0\r\n\r\n",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            server_gb_domain = server_gb_domain,
            from_tag = from_tag,
            contact = self.platform_contact_uri(),
            call_id = call_id,
            sn = sn,
            user_agent = GB28181_USER_AGENT
        );

        self.send(register.as_bytes()).await?;
        Ok(())
    }
}

impl Gb28181Adapter {
    async fn send_broadcast_message(&mut self, target_id: &str, content: &str) -> Result<()> {
        let device = self
            .deps
            .device_lookup
            .find_by_tag(target_id)
            .await
            .ok_or_else(|| AppError::NotFound(format!("Device not found: {}", target_id)))?;

        let sn = self.seq.fetch_add(1, Ordering::SeqCst);

        let call_id = uuid::Uuid::new_v4().to_string().replace("-", "");
        let from_tag = uuid::Uuid::new_v4().to_string().replace("-", "");
        let branch = format!("z9hG4bK{}", &call_id[..7]);

        let server_port = match self.transport {
            TransportType::Tcp => self.deps.config.signaling_server.tcp_signaling_port,
            TransportType::Udp => self.deps.config.signaling_server.udp_signaling_port,
            _ => unreachable!("GB28181 only supports TCP and UDP transport"),
        };

        let server_ip = &self.deps.config.signaling_server.bind_ip;
        let server_gb_id = &self.deps.config.signaling_server.server_gb_id;
        let server_gb_domain = &self.deps.config.signaling_server.server_gb_domain;

        let device_host = device.host.clone();
        let device_port = device.port;

        let to_uri = format!("sip:{}@{}:{}", target_id, device_host, device_port);

        let via = if self.transport == TransportType::Tcp {
            format!(
                "SIP/2.0/TCP {}:{};branch={};rport",
                server_ip, server_port, branch
            )
        } else {
            format!(
                "SIP/2.0/UDP {}:{};branch={};rport",
                server_ip, server_port, branch
            )
        };

        let from_uri = format!("{}@{}:{}", server_gb_id, server_ip, server_port);

        let msg = format!(
            "MESSAGE {to_uri} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{from_uri}>;domain={server_gb_domain};tag={from_tag}\r\n\
             To: <{to_uri}>\r\n\
             Call-ID: {call_id}\r\n\
             CSeq: {sn} MESSAGE\r\n\
             Contact: <{contact}>\r\n\
             Content-Type: Application/MANSCDP+xml\r\n\
             User-Agent: {user_agent}\r\n\
             Content-Length: {content_len}\r\n\
             \r\n\
             {content}",
            to_uri = to_uri,
            via = via,
            from_uri = from_uri,
            server_gb_domain = server_gb_domain,
            from_tag = from_tag,
            contact = self.platform_contact_uri(),
            call_id = call_id,
            sn = sn,
            content_len = content.len(),
            content = content,
            user_agent = GB28181_USER_AGENT
        );

        self.send(msg.as_bytes()).await?;
        Ok(())
    }

    pub async fn send_broadcast_notification(&mut self, target_id: &str) -> Result<()> {
        let xml = self.build_broadcast_notification(target_id);

        self.send_broadcast_message(target_id, &xml).await
    }

    pub async fn notify_alarm(
        &mut self,
        device_tag: &str,
        alarm_type: &str,
        description: &str,
    ) -> Result<()> {
        let sn = chrono::Utc::now().timestamp_millis() % 1000000;
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>Alarm</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<AlarmType>{}</AlarmType><AlarmPriority>0</AlarmPriority><AlarmMethod>1</AlarmMethod>
<AlarmTime>{}</AlarmTime><Description>{}</Description></Notify>"#,
            sn,
            device_tag,
            alarm_type,
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S"),
            description
        );
        self.send_notify(device_tag, "Alarm", &content).await
    }

    pub async fn notify_device_status(&mut self, device_tag: &str, online: bool) -> Result<()> {
        let sn = chrono::Utc::now().timestamp_millis() % 1000000;
        let status = if online { "ON" } else { "OFF" };
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify><CmdType>DeviceStatus</CmdType><SN>{}</SN><DeviceID>{}</DeviceID>
<Online>{}</Online><Status>OK</Status></Notify>"#,
            sn, device_tag, status
        );
        self.send_notify(device_tag, "presence", &content).await
    }

    pub fn build_audio_invite_sdp(
        &self,
        _device_ip: &str,
        audio_port: u16,
        ssrc: u32,
        codecs: &[&str],
    ) -> String {
        let (platform_id, platform_ip, _platform_port) =
            crate::protocol::gb28181::get_gb28181_platform_config()
                .get()
                .map(|(id, _, ip, port)| (id.as_str(), ip.as_str(), *port))
                .unwrap_or(("34020000000000000000", "0.0.0.0", 5060));

        let codec_info: Vec<(&str, u8, &str)> = codecs
            .iter()
            .map(|c| {
                let pt = Self::codec_to_audio_pt(c);
                let (encoding, _clock) = Self::codec_to_audio_rtp_map(c);
                (*c, pt, encoding)
            })
            .collect();

        let pt_list: Vec<String> = codec_info.iter().map(|(_, pt, _)| pt.to_string()).collect();
        let m_line = format!("m=audio {} RTP/AVP {}", audio_port, pt_list.join(" "));

        let mut rtpmap_lines = String::new();
        for (_, pt, encoding) in &codec_info {
            rtpmap_lines.push_str(&format!("a=rtpmap:{} {}/8000\r\n", pt, encoding));
        }

        format!(
            r#"v=0
o={} 0 0 IN IP4 {}
s=Talk
c=IN IP4 {}
t=0 0
{}
a=sendrecv
y={:010}
a=ssrc:{}
{}
"#,
            platform_id, platform_ip, platform_ip, m_line, ssrc, ssrc, rtpmap_lines
        )
    }

    pub fn build_audio_invite_sdp_tcp(
        &self,
        _device_ip: &str,
        tcp_port: u16,
        ssrc: u32,
        codecs: &[&str],
    ) -> String {
        let (platform_id, platform_ip, _platform_port) =
            crate::protocol::gb28181::get_gb28181_platform_config()
                .get()
                .map(|(id, _, ip, port)| (id.as_str(), ip.as_str(), *port))
                .unwrap_or(("34020000000000000000", "0.0.0.0", 5060));

        let codec_info: Vec<(&str, u8, &str)> = codecs
            .iter()
            .map(|c| {
                let pt = Self::codec_to_audio_pt(c);
                let (encoding, _clock) = Self::codec_to_audio_rtp_map(c);
                (*c, pt, encoding)
            })
            .collect();

        let pt_list: Vec<String> = codec_info.iter().map(|(_, pt, _)| pt.to_string()).collect();
        let m_line = format!("m=audio {} TCP/RTP/AVP {}", tcp_port, pt_list.join(" "));

        let mut rtpmap_lines = String::new();
        for (_, pt, encoding) in &codec_info {
            rtpmap_lines.push_str(&format!("a=rtpmap:{} {}/8000\r\n", pt, encoding));
        }

        format!(
            r#"v=0
o={} 0 0 IN IP4 {}
s=Talk
c=IN IP4 {}
t=0 0
{}
a=setup:passive
a=connection:new
a=sendrecv
y={:010}
a=ssrc:{}
{}
"#,
            platform_id, platform_ip, platform_ip, m_line, ssrc, ssrc, rtpmap_lines
        )
    }

    fn build_audio_invite_response_tcp(&self, port: u16, ssrc: u32) -> String {
        let (platform_id, platform_ip, _) = crate::protocol::gb28181::get_gb28181_platform_config()
            .get()
            .map(|(id, _, ip, port)| (id.as_str(), ip.as_str(), *port))
            .unwrap_or(("34020000000000000000", "0.0.0.0", 5060));

        format!(
            "v=0\r\n\
             o={} 0 0 IN IP4 {}\r\n\
             s=Play\r\n\
             c=IN IP4 {}\r\n\
             t=0 0\r\n\
             m=audio {} TCP/RTP/AVP 8\r\n\
             a=rtpmap:8 PCMA/8000\r\n\
             a=recvonly\r\n\
             y={:010}\r\n\
             a=ssrc:{}\r\n",
            platform_id, platform_ip, platform_ip, port, ssrc, ssrc
        )
    }

    fn build_audio_invite_response_tcp_active(&self, platform_port: u16, ssrc: u32) -> String {
        let (platform_id, platform_ip, _) = crate::protocol::gb28181::get_gb28181_platform_config()
            .get()
            .map(|(id, _, ip, port)| (id.as_str(), ip.as_str(), *port))
            .unwrap_or(("34020000000000000000", "0.0.0.0", 5060));

        format!(
            "v=0\r\n\
             o={} 0 0 IN IP4 {}\r\n\
             s=Play\r\n\
             c=IN IP4 {}\r\n\
             t=0 0\r\n\
             m=audio {} TCP/RTP/AVP 8\r\n\
             a=rtpmap:8 PCMA/8000\r\n\
             a=sendonly\r\n\
             a=setup:active\r\n\
             y={:010}\r\n\
             a=ssrc:{}\r\n",
            platform_id, platform_ip, platform_ip, platform_port, ssrc, ssrc
        )
    }

    /// Repeats the INVITE of a session with UDP media. The device answered the
    /// TCP offer with UDP media, so the platform allocates a UDP port and sends
    /// a new INVITE the device can answer.
    async fn fallback_to_udp_media(&mut self, session: &SubSession) -> Result<()> {
        if let Some(server) = self.deps.cluster.get_server(&session.media_server_name) {
            if let Err(e) = server.close_rtp_server(&session.stream_key).await {
                tracing::warn!(
                    "[GB28181] Failed to close the TCP media port of {}: {}",
                    session.stream_key,
                    e
                );
            }
        }

        let device_tag = session.device_tag.clone();
        let channel_id = session.channel_id.clone();

        tracing::warn!(
            "[GB28181] Device {} answered the TCP media offer with UDP, repeating the INVITE with UDP: channel={}",
            device_tag,
            channel_id
        );

        match session.session_type {
            SessionType::Playback => {
                let Some((start_time, end_time)) = session.playback_range else {
                    return Err(AppError::Internal(
                        "Playback session without a recording range".to_string(),
                    ));
                };
                self.start_playback_with_transport(
                    &device_tag,
                    start_time,
                    end_time,
                    Some(RtpTransport::Udp),
                )
                .await
            }
            _ => {
                self.start_with_transport(&device_tag, &channel_id, Some(RtpTransport::Udp))
                    .await
            }
        }
    }

    fn parse_setup_mode(&self, sdp: &str) -> SetupMode {
        let has_tcp = sdp.contains("TCP/RTP/AVP") || sdp.contains("TCP");
        if !has_tcp {
            return SetupMode::Udp;
        }

        let setup_line = sdp.lines().find(|l| l.starts_with("a=setup:"));

        match setup_line {
            Some(line) => {
                if line.contains("active") {
                    SetupMode::TcpActive
                } else {
                    SetupMode::TcpPassive
                }
            }
            None => SetupMode::TcpPassive,
        }
    }

    /// Transport the device answered with in its SDP. `None` when the answer
    /// carries no video media line at all.
    fn answered_media_transport(sdp: &str) -> Option<SetupMode> {
        let video_line = sdp
            .lines()
            .find(|line| line.trim_start().starts_with("m=video"))?;
        let proto = video_line.split_whitespace().nth(2)?;

        if !proto.to_ascii_uppercase().starts_with("TCP") {
            return Some(SetupMode::Udp);
        }

        match sdp
            .lines()
            .find(|line| line.trim_start().starts_with("a=setup:"))
        {
            Some(line) if line.contains("active") => Some(SetupMode::TcpActive),
            _ => Some(SetupMode::TcpPassive),
        }
    }

    fn parse_broadcast_direction(headers: &[(String, String)]) -> BroadcastDirection {
        let subject = Self::get_header(headers, "Subject").unwrap_or_default();

        let (platform_id, _, _, _) = crate::protocol::gb28181::get_gb28181_platform_config()
            .get()
            .map(|(id, domain, ip, port)| (id.clone(), domain.clone(), ip.clone(), *port))
            .unwrap_or_else(|| (String::new(), String::new(), String::new(), 0));

        let parts: Vec<&str> = subject.split(',').collect();
        if parts.len() != 2 {
            return BroadcastDirection::PlatformToDevice;
        }

        let sender_part = parts[0].trim();
        let receiver_part = parts[1].trim();

        let sender_id = sender_part.split(':').next().unwrap_or("").trim();
        let receiver_id = receiver_part.split(':').next().unwrap_or("").trim();

        if sender_id.is_empty() || sender_id == platform_id {
            BroadcastDirection::PlatformToDevice
        } else if sender_id == receiver_id {
            BroadcastDirection::PlatformToDevice
        } else {
            BroadcastDirection::DeviceToPlatform
        }
    }

    fn parse_audio_invite_sdp(&self, sdp: &str) -> Option<(u32, String, u16)> {
        let ssrc = sdp
            .lines()
            .find(|l| l.starts_with("y="))
            .and_then(|l| l[2..].parse().ok())
            .unwrap_or(0);

        let device_ip = sdp
            .lines()
            .find(|l| l.starts_with("c=IN IP4 "))
            .and_then(|l| l.strip_prefix("c=IN IP4 "))
            .unwrap_or("0.0.0.0")
            .to_string();

        let audio_port = sdp
            .lines()
            .find(|l| l.starts_with("m=audio "))
            .and_then(|l| {
                let parts: Vec<&str> = l.split_whitespace().collect();
                if parts.len() >= 2 {
                    parts[1].parse().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);

        Some((ssrc, device_ip, audio_port))
    }

    fn build_audio_invite_response_udp(
        &self,
        port: u16,
        ssrc: u32,
        direction: BroadcastDirection,
    ) -> String {
        let (platform_id, platform_ip, _) = crate::protocol::gb28181::get_gb28181_platform_config()
            .get()
            .map(|(id, _, ip, port)| (id.as_str(), ip.as_str(), *port))
            .unwrap_or(("34020000000000000000", "0.0.0.0", 5060));

        let dir_attr = match direction {
            BroadcastDirection::PlatformToDevice => "a=sendonly",
            BroadcastDirection::DeviceToPlatform => "a=recvonly",
        };

        format!(
            "v=0\r\n\
             o={} 0 0 IN IP4 {}\r\n\
             s=Play\r\n\
             c=IN IP4 {}\r\n\
             t=0 0\r\n\
             m=audio {} RTP/AVP 8\r\n\
             a=rtpmap:8 PCMA/8000\r\n\
             {}\r\n\
             y={:010}\r\n\
             a=ssrc:{}\r\n",
            platform_id, platform_ip, platform_ip, port, dir_attr, ssrc, ssrc
        )
    }

    pub async fn start_audio_talk(
        &mut self,
        device_tag: &str,
        _channel_tag: &str,
        _device_ip: &str,
        _device_audio_port: u16,
        _platform_audio_port: u16,
        _transport: TransportType,
        _node_id: MediaNodeId,
    ) -> Result<()> {
        self.send_broadcast_notification(device_tag).await?;

        Ok(())
    }

    pub async fn finish_audio_talk_setup(
        &mut self,
        device_tag: &str,
        codec: crate::media::AudioCodec,
        peer_addr: SocketAddr,
        transport: TransportType,
        platform_audio_port: u16,
        tcp_server_port: Option<u16>,
    ) -> Result<()> {
        let channel_id = {
            let sessions = self.sessions.read().await;
            sessions.iter()
                .find(|s| s.device_tag == device_tag && s.session_type == SessionType::Broadcast)
                .map(|s| s.channel_id.clone())
                .unwrap_or_else(|| {
                    tracing::warn!("[GB28181] finish_audio_talk_setup: No broadcast session found for device {}", device_tag);
                    String::new()
                })
        };

        if transport == TransportType::Tcp {
            if let Some(port) = tcp_server_port {
                if let Some(manager) = crate::media::get_rtp_server_manager() {
                    if let Some(tcp_server) = manager.get_tcp_server(port).await {
                        let transport_arc =
                            crate::media::GB28181BroadcastVoiceTransport::new_tcp_passive(
                                tcp_server.clone(),
                                rand::random::<u32>(),
                                codec.payload_type(),
                            );
                        let transport_accept = transport_arc.clone();
                        let device_tag_clone = device_tag.to_string();
                        let _channel_id_clone = channel_id.clone();

                        tokio::spawn(async move {
                            match transport_accept.accept().await {
                                Ok(_addr) => {}
                                Err(e) => {
                                    tracing::warn!(
                                        "[GB28181] TCP accept failed for device {}: {}",
                                        device_tag_clone,
                                        e
                                    );
                                }
                            }
                        });

                        let node_id = MediaNodeId::new(
                            MediaNodeType::GB28181_BROADCAST_VOICE,
                            &self.device_tag.clone().unwrap_or("".to_string()),
                            Some(channel_id.clone()),
                        );
                        let node: Arc<dyn MediaNode> =
                            Arc::new(BasicMediaNode::new(node_id, transport_arc.clone()));

                        if let Some(mgr) = crate::media::get_media_session_manager() {
                            let session = mgr.get_or_create(device_tag);
                            session.add_node(node.clone())?;
                        }
                    }
                }
            }
        } else {
            if let Some(manager) = crate::media::get_rtp_server_manager() {
                if let Some(udp_server) = manager.get_udp_server(platform_audio_port).await {
                    let voice_transport = crate::media::GB28181BroadcastVoiceTransport::new_udp(
                        udp_server,
                        peer_addr,
                        rand::random::<u32>(),
                        codec.payload_type(),
                    );

                    let node_id = MediaNodeId::new(
                        MediaNodeType::GB28181_BROADCAST_VOICE,
                        &self.device_tag.clone().unwrap_or("".to_string()),
                        Some(channel_id.clone()),
                    );
                    let node: Arc<dyn MediaNode> =
                        Arc::new(BasicMediaNode::new(node_id, voice_transport));

                    if let Some(mgr) = crate::media::get_media_session_manager() {
                        let session = mgr.get_or_create(device_tag);
                        session.add_node(node.clone())?;
                    }
                } else {
                    tracing::warn!(
                        "[GB28181] UDP server not found for port {}",
                        platform_audio_port
                    );
                }
            }
        }

        let node_id = {
            let sessions = self.sessions.read().await;
            sessions.iter()
                .find(|s| s.device_tag == device_tag && s.session_type == SessionType::Broadcast)
                .and_then(|s| s.node_id.clone())
                .unwrap_or_else(|| {
                    tracing::warn!("[GB28181] finish_audio_talk_setup: No node_id found in SubSession for device {}", device_tag);
                    MediaNodeId::new(MediaNodeType::WebSocket, device_tag, None)
                })
        };

        let event = crate::protocol::event::SignalEvent::AudioTalkReady { node_id };

        if let Err(e) = self.deps.event_publisher.publish(event).await {
            tracing::warn!("[GB28181] Failed to publish AudioTalkReady event: {}", e);
        } else {
        }

        Ok(())
    }

    pub async fn stop_audio_talk_v2(&self, device_tag: &str) -> Result<()> {
        let manager = match crate::media::get_media_session_manager() {
            Some(m) => m,
            None => {
                tracing::warn!("[GB28181] stop_audio_talk_v2: no manager");
                return Ok(());
            }
        };

        {
            let sessions = self.sessions.read().await;
            if let Some(session) = sessions
                .iter()
                .find(|s| s.device_tag == device_tag && s.session_type == SessionType::Broadcast)
            {
                if let Err(e) = self.send_bye_to_session(session).await {
                    tracing::warn!("[GB28181] Failed to send BYE: {}", e);
                }
            } else {
                tracing::warn!(
                    "[GB28181] No broadcast session found in self.sessions for {}",
                    device_tag
                );
            }
        }

        match manager.get(device_tag) {
            Some(session) => {
                let _removed = session.end_all_broadcasts().await;
            }
            None => {
                tracing::warn!(
                    "[GB28181] No session found in manager for device_tag={}",
                    device_tag
                );
            }
        }

        Ok(())
    }

    pub async fn send_audio_to_device(&self, device_tag: &str, pcm_data: &[i16]) -> Result<()> {
        let manager = match crate::media::get_media_session_manager() {
            Some(m) => m,
            None => return Err(AppError::Internal("No MediaSessionManager".into())),
        };

        let session = match manager.get(device_tag) {
            Some(s) => s,
            None => {
                return Err(AppError::Internal(format!(
                    "No session for device: {}",
                    device_tag
                )))
            }
        };

        let nodes = session.get_broadcast_nodes();
        if nodes.is_empty() {
            return Err(AppError::Internal(format!(
                "No broadcast session for device: {}",
                device_tag
            )));
        }

        let mut pcm_bytes = Vec::with_capacity(pcm_data.len() * 2);
        for &sample in pcm_data {
            pcm_bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let mut data_map = HashMap::new();
        data_map.insert(DataType::OrgData, BytesMut::from(&pcm_bytes[..]));
        for node in nodes {
            node.sendto_receivers(data_map.clone()).await?;
        }
        Ok(())
    }

    pub async fn is_audio_talk_active(&self, device_tag: &str) -> bool {
        if let Some(manager) = crate::media::get_media_session_manager() {
            if let Some(session) = manager.get(device_tag) {
                return session.has_broadcast_session();
            }
        }
        false
    }

    pub async fn recv_audio_from_device_v2(&self, device_tag: &str) -> Result<Option<Vec<i16>>> {
        let channel_id = {
            let sessions = self.sessions.read().await;
            sessions
                .iter()
                .find(|s| {
                    s.device_tag == device_tag
                        && s.session_type == SessionType::Broadcast
                        && s.state == SubSessionState::Ok
                })
                .map(|s| s.channel_id.clone())
                .unwrap_or_default()
        };

        if channel_id.is_empty() {
            return Ok(None);
        }

        let manager = match crate::media::get_media_session_manager() {
            Some(m) => m,
            None => return Ok(None),
        };

        let session = match manager.get(device_tag) {
            Some(s) => s,
            None => return Ok(None),
        };

        let node = match session.get_broadcast_node(&channel_id) {
            Some(n) => n,
            None => return Ok(None),
        };

        match node.recv().await {
            Ok(()) => Ok(Some(Vec::new())),
            Err(e) => {
                tracing::warn!("[GB28181] Failed to recv from node: {}", e);
                Err(AppError::Internal(e.to_string()))
            }
        }
    }

    fn build_bye_message(session: &SubSession) -> String {
        let (platform_id, _platform_ip, _platform_port) =
            crate::protocol::gb28181::get_gb28181_platform_config()
                .get()
                .map(|(id, _, ip, port)| (id.as_str(), ip.as_str(), *port))
                .unwrap_or(("34020000000000000000", "0.0.0.0", 5060));

        let branch = format!("z9hG4bK{}", chrono::Utc::now().timestamp_millis());
        let via = Self::signaling_via(
            session.transport,
            &session.signaling_ip,
            session.server_port,
            &branch,
        );

        format!(
            "BYE sip:{}@{}:{} SIP/2.0\r\n\
             Via: {via}\r\n\
             From: <sip:{}@{}:{}>;tag={}\r\n\
             To: <sip:{}@{}:{}>;tag={}\r\n\
             Call-ID: {}\r\n\
             CSeq: {} BYE\r\n\
             User-Agent: {}\r\n\
             Content-Length: 0\r\n\r\n",
            session.device_tag,
            session.device_host,
            session.device_port,
            platform_id,
            session.signaling_ip,
            session.server_port,
            &session.from_tag,
            session.device_tag,
            session.device_host,
            session.device_port,
            session.to_tag.as_deref().unwrap_or(""),
            &session.call_id,
            session.seq + 1,
            GB28181_USER_AGENT
        )
    }

    async fn send_bye_to_session(&self, session: &SubSession) -> Result<()> {
        let sip_msg = Self::build_bye_message(session);

        let send_once = || async {
            match session.transport {
                TransportType::Tcp => {
                    if let Some(ref write_arc) = self.write {
                        sip_log::log_sent(self.remote_addr, &sip_msg);
                        let mut write = write_arc.write().await;
                        write
                            .write_all(sip_msg.as_bytes())
                            .await
                            .map_err(|e| AppError::Internal(e.to_string()))?;
                        let _ = write.flush().await;
                    }
                }
                TransportType::Udp => {
                    if let Some(sender) = crate::protocol::gb28181::get_udp_sender() {
                        let addr = format!("{}:{}", session.device_host, session.device_port);
                        sip_log::log_sent(addr.parse().ok(), &sip_msg);
                        sender
                            .send_to(sip_msg.as_bytes(), &addr)
                            .await
                            .map_err(|e| AppError::Internal(e.to_string()))?;
                    }
                }
                _ => unreachable!("GB28181 only supports TCP and UDP transport"),
            }
            Ok::<(), AppError>(())
        };

        for attempt in 1..=3 {
            if let Err(e) = send_once().await {
                tracing::warn!("[GB28181] BYE attempt {} failed: {}", attempt, e);
                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                continue;
            }
            return Ok(());
        }

        tracing::warn!("[GB28181] All 3 BYE attempts failed, giving up");
        Ok(())
    }
}

fn rand_ssrc() -> u32 {
    rand::random()
}

fn rand_u16() -> u16 {
    rand::random()
}

fn rand_u32() -> u32 {
    rand::random()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_encode_ptz_cmd_compound_up_right() {
        let result = Gb28181Adapter::encode_ptz_cmd_compound(0.5, 0.5, 0.0);
        assert_eq!(&result[6..8], "09", "Up(0x08)+Right(0x01)");
        assert_eq!(&result[8..10], "7F", "pan speed");
        assert_eq!(&result[10..12], "7F", "tilt speed");
        assert_eq!(&result[12..14], "00", "no zoom");
    }

    #[test]
    fn test_encode_ptz_cmd_compound_down_left() {
        let result = Gb28181Adapter::encode_ptz_cmd_compound(-0.5, -0.5, 0.0);
        assert_eq!(&result[6..8], "06", "Down(0x04)+Left(0x02)");
    }

    #[test]
    fn test_encode_ptz_cmd_compound_with_zoom() {
        let result = Gb28181Adapter::encode_ptz_cmd_compound(0.5, 0.0, 0.3);
        assert_eq!(&result[6..8], "11", "Right(0x01)+ZoomIn(0x10)");
        assert_eq!(&result[12..14], "40", "zoom speed in byte 7 high nibble");
    }

    #[test]
    fn test_encode_ptz_cmd_compound_all_stop() {
        assert_eq!(
            Gb28181Adapter::encode_ptz_cmd_compound(0.0, 0.0, 0.0),
            "A50F0100000000B5"
        );
    }

    #[test]
    fn test_encode_ptz_cmd_single_up() {
        assert_eq!(Gb28181Adapter::encode_ptz_cmd("up", 50), "A50F01080080003D");
    }

    #[test]
    fn test_encode_ptz_cmd_single_right() {
        assert_eq!(
            Gb28181Adapter::encode_ptz_cmd("right", 50),
            "A50F010180000036"
        );
    }

    #[test]
    fn test_encode_ptz_cmd_zoom_in() {
        assert_eq!(
            Gb28181Adapter::encode_ptz_cmd("zoom_in", 50),
            "A50F011000008045"
        );
    }

    #[test]
    fn test_datetime_to_ntp_string() {
        use chrono::{TimeZone, Utc};
        let dt = Utc.with_ymd_and_hms(2024, 8, 7, 14, 30, 0).unwrap();
        let result = Gb28181Adapter::datetime_to_ntp_string(dt);
        assert_eq!(result, "20240807143000");
    }

    #[test]
    fn test_build_ptz_xml_compound() {
        let result = Gb28181Adapter::build_ptz_xml_compound("34020000001110000001", 0.5, 0.5, 0.0);
        assert!(result.contains("34020000001110000001"));
        assert!(result.contains("PTZCmd"));
    }

    #[tokio::test]
    async fn test_build_catalog_query() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();

        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.udp_peer = Some("192.168.1.211:5060".parse().unwrap());

        let query = adapter.build_catalog_query();
        let query_str = String::from_utf8_lossy(&query);

        assert!(
            query_str.contains("MESSAGE sip:"),
            "Should contain MESSAGE sip:"
        );
        assert!(
            query_str.contains("12010100001320000011"),
            "Should contain device ID"
        );
        assert!(
            query_str.contains("CmdType>Catalog"),
            "Should contain Catalog command"
        );
        assert!(query_str.contains("Via:"), "Should contain Via header");
        assert!(query_str.contains("CSeq:"), "Should contain CSeq header");
        assert!(query_str.contains("From:"), "Should contain From header");
        assert!(query_str.contains("To:"), "Should contain To header");
        assert!(
            query_str.contains("Call-ID:"),
            "Should contain Call-ID header"
        );
    }

    #[test]
    fn test_parse_contact_header_with_port() {
        let headers = vec![(
            "Contact".to_string(),
            "<sip:12010100001320000011@192.168.1.211:5060>".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_some());
        let (host, port) = result.unwrap();
        assert_eq!(host, "192.168.1.211");
        assert_eq!(port, 5060);
    }

    #[test]
    fn test_parse_contact_header_without_port() {
        let headers = vec![(
            "Contact".to_string(),
            "<sip:12010100001320000011@192.168.1.211>".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_some());
        let (host, port) = result.unwrap();
        assert_eq!(host, "192.168.1.211");
        assert_eq!(port, 5060);
    }

    #[test]
    fn test_parse_contact_header_no_brackets() {
        let headers = vec![(
            "Contact".to_string(),
            "sip:12010100001320000011@192.168.1.211:5060".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_some());
        let (host, port) = result.unwrap();
        assert_eq!(host, "192.168.1.211");
        assert_eq!(port, 5060);
    }

    #[test]
    fn test_parse_contact_header_case_insensitive() {
        let headers = vec![(
            "contact".to_string(),
            "<sip:12010100001320000011@192.168.1.211:5060>".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_some());
        let (host, port) = result.unwrap();
        assert_eq!(host, "192.168.1.211");
        assert_eq!(port, 5060);
    }

    #[test]
    fn test_parse_contact_header_no_contact() {
        let headers = vec![(
            "From".to_string(),
            "<sip:12010100001320000011@192.168.1.211:5060>".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_none());
    }

    #[test]
    fn test_parse_contact_header_ipv6() {
        let headers = vec![(
            "Contact".to_string(),
            "<sip:12010100001320000011@[::1]:5060>".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_some());
        let (host, port) = result.unwrap();
        assert_eq!(host, "[::1]");
        assert_eq!(port, 5060);
    }

    #[test]
    fn test_parse_contact_header_with_params() {
        let headers = vec![(
            "Contact".to_string(),
            "<sip:12010100001320000011@192.168.1.211:5060>;expires=3600".to_string(),
        )];
        let result = Gb28181Adapter::parse_contact_host_port(&headers);
        assert!(result.is_some());
        let (host, port) = result.unwrap();
        assert_eq!(host, "192.168.1.211");
        assert_eq!(port, 5060);
    }

    #[test]
    fn test_parse_tag_from_header() {
        let header = "From: <sip:12010100001320000011@192.168.1.211:5060>;tag=abc123";
        let result = Gb28181Adapter::parse_tag_from_header(header);
        assert_eq!(result, Some("abc123".to_string()));
    }

    #[test]
    fn test_parse_tag_from_header_multiple_tags() {
        let header = "From: <sip:12010100001320000011@192.168.1.211:5060>;tag=first, tag=second";
        let result = Gb28181Adapter::parse_tag_from_header(header);
        assert_eq!(result, Some("first".to_string()));
    }

    #[test]
    fn test_parse_tag_from_header_no_tag() {
        let header = "From: <sip:12010100001320000011@192.168.1.211:5060>";
        let result = Gb28181Adapter::parse_tag_from_header(header);
        assert!(result.is_none());
    }

    #[test]
    fn test_parse_sip_uri() {
        let uri = "sip:12010100001320000011@192.168.1.211:5060";
        let result = Gb28181Adapter::parse_sip_uri(uri);
        assert_eq!(result, "12010100001320000011".to_string());
    }

    #[test]
    fn test_parse_sip_uri_with_angle_brackets() {
        let uri = "<sip:12010100001320000011@192.168.1.211:5060>";
        let result = Gb28181Adapter::parse_sip_uri(uri);
        assert_eq!(result, "12010100001320000011".to_string());
    }

    #[test]
    fn test_parse_sip_uri_no_user() {
        let uri = "sip:192.168.1.211:5060";
        let result = Gb28181Adapter::parse_sip_uri(uri);
        assert_eq!(result, "192.168.1.211:5060".to_string());
    }

    #[test]
    fn test_parse_sip_uri_with_domain() {
        let uri = "sip:12010100001320000011@192.168.1.211:5060";
        let result = Gb28181Adapter::parse_sip_uri_with_domain(uri);
        assert_eq!(
            result,
            "sip:12010100001320000011@192.168.1.211:5060".to_string()
        );
    }

    #[test]
    fn test_parse_sip_uri_with_domain_no_sip_prefix() {
        let uri = "12010100001320000011@192.168.1.211:5060";
        let result = Gb28181Adapter::parse_sip_uri_with_domain(uri);
        assert_eq!(
            result,
            "sip:12010100001320000011@192.168.1.211:5060".to_string()
        );
    }

    #[test]
    fn test_parse_via_branch() {
        let headers = vec![(
            "Via".to_string(),
            "SIP/2.0/UDP 192.168.1.100:5060;branch=z9hG4bKabc123;rport".to_string(),
        )];
        let result = Gb28181Adapter::parse_via_branch(&headers);
        assert_eq!(result, "z9hG4bKabc123".to_string());
    }

    #[test]
    fn test_parse_via_branch_no_branch() {
        let headers = vec![(
            "Via".to_string(),
            "SIP/2.0/UDP 192.168.1.100:5060;rport".to_string(),
        )];
        let result = Gb28181Adapter::parse_via_branch(&headers);
        assert_eq!(result, "z9hG4bKdefault".to_string());
    }

    #[test]
    fn test_parse_via_received() {
        let headers = vec![(
            "Via".to_string(),
            "SIP/2.0/UDP 192.168.1.100:5060;received=10.0.0.1;branch=z9hG4bKabc123".to_string(),
        )];
        let result = Gb28181Adapter::parse_via_received(&headers);
        assert_eq!(result, Some("10.0.0.1".to_string()));
    }

    #[test]
    fn test_parse_via_rport() {
        let headers = vec![(
            "Via".to_string(),
            "SIP/2.0/UDP 192.168.1.100:5060;rport=5070;branch=z9hG4bKabc123".to_string(),
        )];
        let result = Gb28181Adapter::parse_via_rport(&headers);
        assert_eq!(result, Some(5070));
    }

    #[test]
    fn test_parse_via_rport_only() {
        let headers = vec![(
            "Via".to_string(),
            "SIP/2.0/UDP 192.168.1.100:5060;rport;branch=z9hG4bKabc123".to_string(),
        )];
        let result = Gb28181Adapter::parse_via_rport(&headers);
        assert_eq!(result, Some(0));
    }

    #[test]
    fn test_parse_cseq_line() {
        let headers = vec![("CSeq".to_string(), "1 REGISTER".to_string())];
        let result = Gb28181Adapter::parse_cseq_line(&headers);
        assert_eq!(result, "1 REGISTER".to_string());
    }

    #[test]
    fn test_parse_cseq_line_default() {
        let headers = vec![];
        let result = Gb28181Adapter::parse_cseq_line(&headers);
        assert_eq!(result, "1 REGISTER".to_string());
    }

    #[test]
    fn test_build_401_response() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.transport = TransportType::Udp;

        let req = RequestHeaders {
            from_uri: "sip:12010100001320000011@3101150000".to_string(),
            from_tag: Some("from_tag_123".to_string()),
            to_uri: "sip:31011500001000000001@3101150000".to_string(),
            to_tag: "to_tag_456".to_string(),
            call_id: "call_id_789".to_string(),
            cseq: "1 REGISTER".to_string(),
            via_branch: "z9hG4bKbranch".to_string(),
            contact: None,
        };

        let response = adapter.build_401_response(&req, "realm123");

        assert!(response.contains("SIP/2.0 401 Unauthorized"));
        assert!(response.contains("Via:"));
        assert!(response.contains("From: <sip:12010100001320000011@3101150000>;tag=from_tag_123"));
        assert!(response.contains("To: <sip:31011500001000000001@3101150000>;tag=to_tag_456"));
        assert!(response.contains("CSeq: 1 REGISTER"));
        assert!(response.contains("Call-ID: call_id_789"));
        assert!(response.contains("WWW-Authenticate: Digest realm=\"realm123\""));
        assert!(response.ends_with("\r\n\r\n"));
    }

    #[test]
    fn test_build_403_response() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.transport = TransportType::Udp;

        let req = RequestHeaders {
            from_uri: "sip:12010100001320000011@3101150000".to_string(),
            from_tag: Some("from_tag_123".to_string()),
            to_uri: "sip:31011500001000000001@3101150000".to_string(),
            to_tag: "to_tag_456".to_string(),
            call_id: "call_id_789".to_string(),
            cseq: "1 REGISTER".to_string(),
            via_branch: "z9hG4bKbranch".to_string(),
            contact: None,
        };

        let response = adapter.build_403_response(&req);

        assert!(response.contains("SIP/2.0 403 Forbidden"));
        assert!(response.contains("Via:"));
        assert!(response.contains("From:"));
        assert!(response.contains("To:"));
        assert!(response.contains("CSeq: 1 REGISTER"));
        assert!(response.contains("Call-ID: call_id_789"));
        assert!(response.ends_with("\r\n\r\n"));
    }

    #[test]
    fn test_sip_response_headers_are_well_formed() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.transport = TransportType::Udp;

        let response = adapter.build_sip_response_only_headers_with_to(
            200,
            "OK",
            "z9hG4bKbranch",
            "2 REGISTER",
            Some("sip:12010100001320000011@3101150000"),
            Some("348752396"),
            Some("sip:12010100001320000011@3101150000"),
            None,
            None,
            Some("1391250603"),
            None,
        );

        let (header_section, _body) = response
            .split_once("\r\n\r\n")
            .expect("SIP response must terminate its header section with CRLFCRLF");
        assert!(
            header_section.contains(&format!("User-Agent: {}", GB28181_USER_AGENT)),
            "User-Agent header must be populated, got:\n{}",
            header_section
        );
        assert!(
            !header_section.contains("User-Agent: \r\n"),
            "User-Agent header must not be empty, got:\n{}",
            header_section
        );
    }

    #[tokio::test]
    async fn test_register_retransmission_gets_same_response() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.transport = TransportType::Udp;

        let nonce = crate::protocol::gb28181::auth::generate_nonce();
        let uri = "sip:31011500001000000001@3101150000";
        let realm = "test_realm";
        let username = "12010100001320000011";
        let password = "test_password";

        let ha1 = format!(
            "{:x}",
            md5::compute(format!("{}:{}:{}", username, realm, password))
        );
        let ha2 = format!("{:x}", md5::compute(format!("REGISTER:{}", uri)));
        let digest = format!("{:x}", md5::compute(format!("{}:{}:{}", ha1, nonce, ha2)));

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/UDP 192.168.1.211:5060;rport;branch=z9hG4bK1234".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001320000011@3101150000>;tag=348752396".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:12010100001320000011@3101150000>".to_string(),
            ),
            ("Call-ID".to_string(), "1391250603".to_string()),
            ("CSeq".to_string(), "2 REGISTER".to_string()),
            (
                "Contact".to_string(),
                "<sip:12010100001320000011@192.168.1.211:5060>".to_string(),
            ),
            (
                "Authorization".to_string(),
                format!(
                    "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\", algorithm=MD5",
                    username, realm, nonce, uri, digest
                ),
            ),
            ("Expires".to_string(), "3600".to_string()),
        ];

        let (_event, first) = adapter.handle_register(&headers, "").await;
        let first = first.expect("first REGISTER must produce a response");
        assert!(
            first.starts_with("SIP/2.0 200 OK"),
            "first REGISTER should be accepted, got: {}",
            first
        );

        let (_event, second) = adapter.handle_register(&headers, "").await;
        let second = second.expect("retransmission must produce a response");
        assert_eq!(
            second, first,
            "a retransmitted REGISTER must be answered with the very same response, not a new challenge"
        );
    }

    #[tokio::test]
    async fn test_register_challenge_is_stable_across_retransmissions() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.transport = TransportType::Udp;

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/UDP 192.168.1.211:5060;rport;branch=z9hG4bK777".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001320000011@3101150000>;tag=348752396".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:12010100001320000011@3101150000>".to_string(),
            ),
            ("Call-ID".to_string(), "1984514002".to_string()),
            ("CSeq".to_string(), "1 REGISTER".to_string()),
            ("Expires".to_string(), "3600".to_string()),
        ];

        let (_event, first) = adapter.handle_register(&headers, "").await;
        let first = first.expect("unauthenticated REGISTER must produce a challenge");
        assert!(
            first.starts_with("SIP/2.0 401 Unauthorized"),
            "unauthenticated REGISTER must be challenged, got: {}",
            first
        );

        let (_event, second) = adapter.handle_register(&headers, "").await;
        let second = second.expect("retransmission must produce a response");
        assert_eq!(
            second, first,
            "a retransmitted challenge must reuse the same nonce"
        );
    }

    #[tokio::test]
    async fn test_401_response_echoes_request_headers() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.transport = TransportType::Udp;

        // Stale state left over from a previous transaction.
        adapter.from_uri = Some("sip:12010100001320000011@3101150000".to_string());
        adapter.from_tag = Some("60801440".to_string());
        adapter.call_id = Some("1984514002".to_string());
        adapter.to_tag = Some("stale_to_tag".to_string());

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/UDP 192.168.1.211:5060;rport;branch=z9hG4bK999".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001320000011@3101150000>;tag=348752396".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:31011500001000000001@3101150000>".to_string(),
            ),
            ("Call-ID".to_string(), "1391250603".to_string()),
            ("CSeq".to_string(), "2 REGISTER".to_string()),
        ];

        let (_event, response) = adapter.handle_register(&headers, "").await;
        let response = response.expect("challenge expected");

        assert!(
            response.contains("From: <sip:12010100001320000011@3101150000>;tag=348752396"),
            "401 must echo the From header of the request, got: {}",
            response
        );
        assert!(
            response.contains("To: <sip:31011500001000000001@3101150000>"),
            "401 must echo the To header of the request, got: {}",
            response
        );
        assert!(
            response.contains("Call-ID: 1391250603"),
            "401 must echo the Call-ID of the request, got: {}",
            response
        );
        assert!(
            !response.contains("60801440") && !response.contains("1984514002"),
            "401 must not reuse state of a previous transaction, got: {}",
            response
        );
    }

    #[tokio::test]
    async fn test_trait_set_local_addr_stores_the_address() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        let addr: SocketAddr = "192.168.1.7:5061".parse().unwrap();

        // The transport servers call it through the trait, so the trait
        // implementation has to store the address.
        <Gb28181Adapter as SignalAdapter>::set_local_addr(&mut adapter, addr)
            .await
            .unwrap();

        assert_eq!(
            adapter.local_addr,
            Some(addr),
            "the local address must be known, it is part of the SIP log"
        );
    }

    #[tokio::test]
    async fn test_received_message_is_logged_with_both_addresses() {
        let raw = "REGISTER sip:31011500001000000001@3101150000 SIP/2.0\r\n\
                   Via: SIP/2.0/UDP 192.168.1.211:5060;rport;branch=z9hG4bK1\r\n\
                   From: <sip:12010100001320000011@3101150000>;tag=348752396\r\n\
                   To: <sip:12010100001320000011@3101150000>\r\n\
                   Call-ID: 1391250603\r\n\
                   CSeq: 1 REGISTER\r\n\
                   Content-Length: 0\r\n\r\n";

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.transport = TransportType::Udp;
        adapter.remote_addr = Some("192.168.1.211:5060".parse().unwrap());
        adapter.local_addr = Some("192.168.1.7:5061".parse().unwrap());

        let buffer = crate::protocol::gb28181::sip_log::log_capture();
        let _guard = crate::protocol::gb28181::sip_log::log_capture_guard();
        crate::protocol::gb28181::sip_log::set_enabled(true);
        buffer.lock().unwrap().clear();

        adapter.parse(raw.as_bytes()).await.unwrap();

        let logs = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        crate::protocol::gb28181::sip_log::set_enabled(false);
        assert!(
            logs.contains(
                "sip: receive from 192.168.1.211:5060 -> to 192.168.1.7:5061: full receive message"
            ),
            "the received message must be logged with both addresses, got:\n{}",
            logs
        );
        assert!(
            logs.contains("CSeq: 1 REGISTER") && logs.contains("Call-ID: 1391250603"),
            "the full message must be part of the log, got:\n{}",
            logs
        );
    }

    #[tokio::test]
    async fn test_sent_message_is_logged_with_the_destination() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.transport = TransportType::Udp;
        adapter.remote_addr = Some("192.168.1.211:5060".parse().unwrap());
        adapter.udp_peer = Some("192.168.1.211:5060".parse().unwrap());

        let buffer = crate::protocol::gb28181::sip_log::log_capture();
        let _guard = crate::protocol::gb28181::sip_log::log_capture_guard();
        crate::protocol::gb28181::sip_log::set_enabled(true);
        buffer.lock().unwrap().clear();

        // No socket is needed: the adapter has no writer, the log happens
        // before the transport is used.
        let _ = adapter
            .send(b"SIP/2.0 200 OK\r\nCSeq: 1 REGISTER\r\n\r\n")
            .await;

        let logs = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        crate::protocol::gb28181::sip_log::set_enabled(false);
        assert!(
            logs.contains("sip: send to 192.168.1.211:5060: full send message"),
            "the sent message must be logged with its destination, got:\n{}",
            logs
        );
        assert!(
            logs.contains("SIP/2.0 200 OK"),
            "the full message must be part of the log, got:\n{}",
            logs
        );
    }

    #[test]
    fn test_codec_to_video_pt() {
        assert_eq!(Gb28181Adapter::codec_to_video_pt("PS"), 96);
        assert_eq!(Gb28181Adapter::codec_to_video_pt("H264"), 98);
        assert_eq!(Gb28181Adapter::codec_to_video_pt("H265"), 99);
        assert_eq!(Gb28181Adapter::codec_to_video_pt("h264"), 98);
        assert_eq!(Gb28181Adapter::codec_to_video_pt("MPEG4"), 97);
    }

    #[test]
    fn test_codec_to_audio_pt() {
        assert_eq!(Gb28181Adapter::codec_to_audio_pt("PCMA"), 8);
        assert_eq!(Gb28181Adapter::codec_to_audio_pt("G711A"), 8);
        assert_eq!(Gb28181Adapter::codec_to_audio_pt("PCMU"), 0);
        assert_eq!(Gb28181Adapter::codec_to_audio_pt("G711U"), 0);
        assert_eq!(Gb28181Adapter::codec_to_audio_pt("AAC"), 97);
    }

    #[test]
    fn test_codec_to_rtp_map() {
        let (encoding, clock) = Gb28181Adapter::codec_to_rtp_map("PS");
        assert_eq!(encoding, "PS");
        assert_eq!(clock, 90000);

        let (encoding, clock) = Gb28181Adapter::codec_to_rtp_map("H264");
        assert_eq!(encoding, "H264");
        assert_eq!(clock, 90000);
    }

    #[test]
    fn test_codec_to_audio_rtp_map() {
        let (encoding, clock) = Gb28181Adapter::codec_to_audio_rtp_map("PCMA");
        assert_eq!(encoding, "PCMA");
        assert_eq!(clock, 8000);

        let (encoding, clock) = Gb28181Adapter::codec_to_audio_rtp_map("G722");
        assert_eq!(encoding, "G722");
        assert_eq!(clock, 8000);
    }

    #[test]
    fn test_is_valid_gb28181_device_id() {
        assert!(Gb28181Adapter::is_valid_gb28181_device_id(
            "12010100001320000011"
        ));
        assert!(Gb28181Adapter::is_valid_gb28181_device_id("1234567890"));
        assert!(!Gb28181Adapter::is_valid_gb28181_device_id("123456"));
        assert!(!Gb28181Adapter::is_valid_gb28181_device_id(""));
        assert!(!Gb28181Adapter::is_valid_gb28181_device_id(
            "123456789012345678901"
        ));
        assert!(!Gb28181Adapter::is_valid_gb28181_device_id(
            "12010100001320000abc"
        ));
    }

    #[test]
    fn test_parse_subject_device_id() {
        assert_eq!(
            Gb28181Adapter::parse_subject_device_id("12010100001320000011:31011500001000000001:0"),
            Some("12010100001320000011".to_string())
        );
        assert_eq!(Gb28181Adapter::parse_subject_device_id("invalid"), None);
    }

    #[test]
    fn test_parse_ssrc_from_sdp() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Play\r\ny=00001234\r\n";
        let result = Gb28181Adapter::parse_ssrc_from_sdp(sdp);
        assert_eq!(result, Some(1234));
    }

    #[test]
    fn test_parse_ssrc_from_sdp_not_found() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Play\r\n";
        let result = Gb28181Adapter::parse_ssrc_from_sdp(sdp);
        assert_eq!(result, None);
    }

    #[test]
    fn test_truncate_20() {
        assert_eq!(
            Gb28181Adapter::truncate_20("12345678901234567890"),
            "12345678901234567890"
        );
        assert_eq!(
            Gb28181Adapter::truncate_20("123456789012345678901"),
            "12345678901234567890"
        );
        assert_eq!(Gb28181Adapter::truncate_20("short"), "short");
    }

    #[test]
    fn test_truncate_32() {
        assert_eq!(
            Gb28181Adapter::truncate_32("12345678901234567890123456789012"),
            "12345678901234567890123456789012"
        );
        assert_eq!(
            Gb28181Adapter::truncate_32("123456789012345678901234567890123"),
            "12345678901234567890123456789012"
        );
        assert_eq!(Gb28181Adapter::truncate_32("short"), "short");
    }

    #[test]
    fn test_detect_version() {
        assert_eq!(
            Gb28181Adapter::detect_version("GB28181"),
            Gb28181Version::Gb2016
        );
        assert_eq!(
            Gb28181Adapter::detect_version("something GB28181 something"),
            Gb28181Version::Gb2016
        );
        assert_eq!(
            Gb28181Adapter::detect_version("something 28181 something"),
            Gb28181Version::Gb2016
        );
        assert_eq!(
            Gb28181Adapter::detect_version("other"),
            Gb28181Version::Gb2016
        );
    }

    #[test]
    fn test_best_direction() {
        assert_eq!(Gb28181Adapter::best_direction(0.5, 0.0, 0.0), "right");
        assert_eq!(Gb28181Adapter::best_direction(-0.5, 0.0, 0.0), "left");
        assert_eq!(Gb28181Adapter::best_direction(0.0, 0.5, 0.0), "up");
        assert_eq!(Gb28181Adapter::best_direction(0.0, -0.5, 0.0), "down");
        assert_eq!(Gb28181Adapter::best_direction(0.0, 0.0, 0.5), "zoom_in");
        assert_eq!(Gb28181Adapter::best_direction(0.0, 0.0, -0.5), "zoom_out");
        assert_eq!(Gb28181Adapter::best_direction(0.3, 0.3, 0.0), "right");
    }

    #[test]
    fn test_build_device_info_response() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.seq = Arc::new(AtomicU32::new(100));

        let response = adapter.build_device_info_response();

        assert!(response.contains("<CmdType>DeviceInfo</CmdType>"));
        assert!(response.contains("<DeviceID>12010100001320000011</DeviceID>"));
        assert!(response.contains("<DeviceName>IPC</DeviceName>"));
        assert!(response.contains("<Manufacturer>RustCam</Manufacturer>"));
        assert!(response.contains("<Model>RustCam-GB28181</Model>"));
    }

    #[test]
    fn test_build_device_status_response() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.seq = Arc::new(AtomicU32::new(100));

        let response = adapter.build_device_status_response();

        assert!(response.contains("<CmdType>DeviceStatus</CmdType>"));
        assert!(response.contains("<DeviceID>12010100001320000011</DeviceID>"));
        assert!(response.contains("<Online>ON</Online>"));
        assert!(response.contains("<Status>OK</Status>"));
    }

    #[test]
    fn test_build_catalog_response() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_name = Some("Test Camera".to_string());
        adapter.seq = Arc::new(AtomicU32::new(100));

        let response = adapter.build_catalog_response("34020000001110000001");

        assert!(response.contains("<CmdType>Catalog</CmdType>"));
        assert!(response.contains("<DeviceID>12010100001320000011</DeviceID>"));
        assert!(response.contains("<SN>100</SN>"));
        assert!(response.contains("<DeviceID>34020000001110000001</DeviceID>"));
        assert!(response.contains("<SumNum>1</SumNum>"));
    }

    #[test]
    fn test_parse_channel_id_from_device_id() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID>
<ChannelID>34020000001110000001</ChannelID></Response>"#;

        let result = Gb28181Adapter::parse_channel_id(body);
        assert_eq!(result, Some("34020000001110000001".to_string()));
    }

    #[test]
    fn test_parse_channel_id_from_channel_id() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID>
<ChannelID>34020000001110000001</ChannelID></Response>"#;

        let result = Gb28181Adapter::parse_channel_id(body);
        assert_eq!(result, Some("34020000001110000001".to_string()));
    }

    #[test]
    fn test_parse_xml_field() {
        let xml = r#"<Item><DeviceID>34020000001110000001</DeviceID><Name>Camera1</Name><Status>ON</Status></Item>"#;

        assert_eq!(
            Gb28181Adapter::parse_xml_field(xml, "DeviceID"),
            Some("34020000001110000001".to_string())
        );
        assert_eq!(
            Gb28181Adapter::parse_xml_field(xml, "Name"),
            Some("Camera1".to_string())
        );
        assert_eq!(
            Gb28181Adapter::parse_xml_field(xml, "Status"),
            Some("ON".to_string())
        );
        assert_eq!(Gb28181Adapter::parse_xml_field(xml, "NonExistent"), None);
    }

    #[test]
    fn test_parse_catalog_response_single_channel() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID><SumNum>1</SumNum>
<DeviceList><Item><DeviceID>34020000001110000001</DeviceID><Name>Camera1</Name><Manufacturer>Hikvision</Manufacturer>
<Model>DS-2CD3T46FWD-I</Model><Status>ON</Status><PTZType>3</PTZType>
<Parental>0</Parental><ParentID>12010100001320000011</ParentID><Address>192.168.1.100</Address><IPAddress>192.168.1.100</IPAddress><Port>8000</Port>
<Info><DeviceType>IPC</DeviceType><Protocol>GB28181</Protocol></Info></Item></DeviceList></Response>"#;

        let channels = adapter.parse_catalog_response(body);

        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].device_id, "34020000001110000001");
        assert_eq!(channels[0].name, "Camera1");
        assert_eq!(channels[0].manufacturer, Some("Hikvision".to_string()));
        assert_eq!(channels[0].model, Some("DS-2CD3T46FWD-I".to_string()));
        assert_eq!(channels[0].status, "ON");
        assert!(!channels[0].parental);
        assert_eq!(
            channels[0].parent_id,
            Some("12010100001320000011".to_string())
        );
        assert_eq!(channels[0].ip_address, Some("192.168.1.100".to_string()));
        assert_eq!(channels[0].port, Some(8000));
    }

    #[test]
    fn test_parse_catalog_response_multiple_channels() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID><SumNum>2</SumNum>
<DeviceList>
<Item><DeviceID>34020000001110000001</DeviceID><Name>Camera1</Name><Status>ON</Status><Parental>0</Parental></Item>
<Item><DeviceID>34020000001110000002</DeviceID><Name>Camera2</Name><Status>OFF</Status><Parental>0</Parental></Item>
</DeviceList></Response>"#;

        let channels = adapter.parse_catalog_response(body);

        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].device_id, "34020000001110000001");
        assert_eq!(channels[0].name, "Camera1");
        assert_eq!(channels[1].device_id, "34020000001110000002");
        assert_eq!(channels[1].name, "Camera2");
    }

    #[test]
    fn test_parse_catalog_response_with_parent() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID><SumNum>1</SumNum>
<DeviceList><Item><DeviceID>34020000001110000001</DeviceID><Name>Camera1</Name><Status>ON</Status><Parental>1</Parental></Item></DeviceList></Response>"#;

        let channels = adapter.parse_catalog_response(body);

        assert_eq!(channels.len(), 1);
        assert!(channels[0].parental);
    }

    fn assert_ptz_xml(direction: &str, expected: &str) {
        let result = Gb28181Adapter::build_ptz_xml("34020000001110000001", direction, 50);
        assert!(
            result.contains("<CmdType>DeviceControl</CmdType>"),
            "{}",
            result
        );
        assert!(result.contains("<DeviceID>34020000001110000001</DeviceID>"));
        assert!(
            result.contains(&format!("<PTZCmd>{}</PTZCmd>", expected)),
            "direction={} expected={} body={}",
            direction,
            expected,
            result
        );
        assert!(!result.contains("<Notify>"));
    }

    #[test]
    fn test_build_ptz_xml_up() {
        assert_ptz_xml("up", "A50F01080080003D");
    }

    #[test]
    fn test_build_ptz_xml_down() {
        assert_ptz_xml("down", "A50F010400800039");
    }

    #[test]
    fn test_build_ptz_xml_left() {
        assert_ptz_xml("left", "A50F010280000037");
    }

    #[test]
    fn test_build_ptz_xml_right() {
        assert_ptz_xml("right", "A50F010180000036");
    }

    #[test]
    fn test_build_ptz_xml_zoom_in() {
        assert_ptz_xml("zoom_in", "A50F011000008045");
    }

    #[test]
    fn test_build_ptz_xml_zoom_out() {
        assert_ptz_xml("zoom_out", "A50F012000008055");
    }

    #[test]
    fn test_build_ptz_xml_iris_in() {
        assert_ptz_xml("iris_in", "A50F014400800079");
    }

    #[test]
    fn test_build_ptz_xml_iris_out() {
        assert_ptz_xml("iris_out", "A50F01480080007D");
    }

    #[test]
    fn test_build_ptz_xml_stop() {
        assert_ptz_xml("stop", "A50F0100000000B5");
    }

    #[test]
    fn test_parse_contact_with_device_id() {
        let contact = "<sip:12010100001320000011@192.168.1.211:5060>";

        let uri = contact
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .map(|s| s.to_string())
            .unwrap_or_else(|| contact.to_string());
        assert_eq!(uri, "sip:12010100001320000011@192.168.1.211:5060");

        let without_sip = uri
            .strip_prefix("sip:")
            .map(|s| s.to_string())
            .unwrap_or_else(|| uri.clone());
        assert_eq!(without_sip, "12010100001320000011@192.168.1.211:5060");

        let parts: Vec<&str> = without_sip.rsplitn(2, '@').collect();
        assert_eq!(
            parts.len(),
            2,
            "Should have 2 parts after @ split, got {:?}",
            parts
        );
        assert_eq!(
            parts[0], "192.168.1.211:5060",
            "parts[0] should be host:port"
        );
        assert_eq!(
            parts[1], "12010100001320000011",
            "parts[1] should be device_id"
        );

        let host_port = parts[0];
        let device_id = parts[1];

        let hp_parts: Vec<&str> = host_port.rsplitn(2, ':').collect();
        assert_eq!(
            hp_parts.len(),
            2,
            "Should have 2 parts after : split, got {:?}",
            hp_parts
        );
        assert_eq!(hp_parts[0], "5060", "hp_parts[0] should be port");
        assert_eq!(hp_parts[1], "192.168.1.211", "hp_parts[1] should be host");

        let host = hp_parts[1].to_string();
        let port: u16 = hp_parts[0].parse().unwrap();

        assert_eq!(device_id, "12010100001320000011");
        assert_eq!(host, "192.168.1.211");
        assert_eq!(port, 5060);

        let ack_target = format!("sip:{}@{}:{}", device_id, host, port);
        assert_eq!(ack_target, "sip:12010100001320000011@192.168.1.211:5060");
    }

    #[tokio::test]
    async fn test_build_broadcast_notification() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.udp_peer = Some("192.168.1.211:5060".parse().unwrap());

        let xml = adapter.build_broadcast_notification("12010100001320000012");

        assert!(
            xml.contains("<CmdType>Broadcast</CmdType>"),
            "Should contain Broadcast command type"
        );
        assert!(
            xml.contains("<SourceID>31011500001000000001</SourceID>"),
            "Should contain source platform ID"
        );
        assert!(
            xml.contains("<TargetID>12010100001320000012</TargetID>"),
            "Should contain target ID"
        );
    }

    #[tokio::test]
    async fn test_parse_broadcast_answer_accept() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let body = r#"<?xml version="1.0"?>
<Response>
<CmdType>Broadcast</CmdType>
<SN>1</SN>
<DeviceID>12010100001320000011</DeviceID>
<Result>Accept</Result>
<AudioPort>50000</AudioPort>
</Response>"#;

        let result = adapter.parse_broadcast_answer(body);
        assert!(result.is_some());
        let (accept, port) = result.unwrap();
        assert!(accept, "Should be accepted");
        assert_eq!(port, Some(50000), "Audio port should be 50000");
    }

    #[tokio::test]
    async fn test_parse_broadcast_answer_reject() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let body = r#"<?xml version="1.0"?>
<Response>
<CmdType>Broadcast</CmdType>
<SN>1</SN>
<DeviceID>12010100001320000011</DeviceID>
<Result>Reject</Result>
</Response>"#;

        let result = adapter.parse_broadcast_answer(body);
        assert!(result.is_some());
        let (accept, port) = result.unwrap();
        assert!(!accept, "Should be rejected");
        assert_eq!(port, None, "Audio port should be None");
    }

    #[tokio::test]
    async fn test_build_audio_invite_response_tcp() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let sdp = adapter.build_audio_invite_response_tcp(50000, 12345678);

        assert!(
            sdp.contains("m=audio 50000 TCP/RTP/AVP 8"),
            "Should contain audio m-line with TCP/RTP/AVP"
        );
        assert!(
            sdp.contains("a=rtpmap:8 PCMA/8000"),
            "Should contain PCMA/8000 rtpmap"
        );
        assert!(
            sdp.contains("a=recvonly"),
            "Should contain recvonly direction"
        );
        assert!(
            sdp.contains("y=0012345678"),
            "Should contain SSRC in y-line"
        );
    }

    #[test]
    fn test_parse_xml_field_with_attributes() {
        let xml = r#"<Response><DeviceID attr=">">34020000001110000001</DeviceID></Response>"#;
        let result = Gb28181Adapter::parse_xml_field(xml, "DeviceID");
        assert_eq!(result, Some("34020000001110000001".to_string()));
    }

    #[test]
    fn test_parse_xml_field_with_special_chars_in_content() {
        let xml = r#"<Name>Camera <Front> 1</Name>"#;
        let result = Gb28181Adapter::parse_xml_field(xml, "Name");
        assert_eq!(result, Some("Camera <Front> 1".to_string()));
    }

    #[test]
    fn test_parse_xml_field_with_escaped_special_chars() {
        let xml = r#"<Response><Name>Camera &lt;Front&gt; 1</Name></Response>"#;
        let result = Gb28181Adapter::parse_xml_field(xml, "Name");
        assert_eq!(result, Some("Camera <Front> 1".to_string()));
    }

    #[test]
    fn test_parse_xml_field_missing_tag_returns_none() {
        let xml = r#"<Response><Name>Camera 1</Name></Response>"#;
        assert_eq!(Gb28181Adapter::parse_xml_field(xml, "DeviceID"), None);
    }

    #[test]
    fn test_parse_xml_field_malformed_document_falls_back_to_scan() {
        let xml =
            r#"<Response><DeviceID>34020000001110000001</DeviceID><Name>Cam <Front> 1</Name>"#;
        let result = Gb28181Adapter::parse_xml_field(xml, "DeviceID");
        assert_eq!(result, Some("34020000001110000001".to_string()));
    }

    #[test]
    fn test_parse_catalog_response_with_info_block() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID><SumNum>1</SumNum>
<DeviceList><Item><DeviceID>34020000001110000001</DeviceID><Name>Camera1</Name><Status>ON</Status><Parental>0</Parental>
<Info><DeviceType>IPC</DeviceType><Protocol>GB28181</Protocol><PTZType>3</PTZType><VideoInputNumber>1</VideoInputNumber><AudioInputNumber>1</AudioInputNumber><AlarmOutputNumber>0</AlarmOutputNumber></Info>
</Item></DeviceList></Response>"#;

        let channels = adapter.parse_catalog_response(body);

        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].device_id, "34020000001110000001");
        assert_eq!(channels[0].name, "Camera1");
        assert!(channels[0].info.is_some());
        let info = channels[0].info.as_ref().unwrap();
        assert_eq!(info.device_type, Some("IPC".to_string()));
        assert_eq!(info.protocol, Some("GB28181".to_string()));
        assert_eq!(info.ptz_type, Some(3));
        assert_eq!(info.video_input_number, Some(1));
        assert_eq!(info.audio_input_number, Some(1));
        assert_eq!(info.alarm_output_number, Some(0));
    }

    #[test]
    fn test_parse_catalog_response_empty_returns_empty_vec() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Response><CmdType>Catalog</CmdType><SN>1</SN><DeviceID>12010100001320000011</DeviceID><SumNum>0</SumNum>
<DeviceList></DeviceList></Response>"#;

        let channels = adapter.parse_catalog_response(body);
        assert_eq!(channels.len(), 0);
    }

    #[test]
    fn test_parse_catalog_response_real_data() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let body = r#"<?xml version="1.0" encoding="GB2312"?>
<Response>
<CmdType>Catalog</CmdType>
<SN>1</SN>
<DeviceID>12010100001320000011</DeviceID>
<SumNum>2</SumNum>
<DeviceList Num="2">
<Item>
<DeviceID>12010100001310000011</DeviceID>
<Name>Camera 01</Name>
<Manufacturer>Hikvision</Manufacturer>
<Model>IP Camera</Model>
<Owner>Owner</Owner>
<CivilCode>3101150000</CivilCode>
<Address>Address</Address>
<Parental>0</Parental>
<ParentID>31011500001000000001</ParentID>
<SafetyWay>0</SafetyWay>
<RegisterWay>1</RegisterWay>
<Secrecy>0</Secrecy>
<Status>ON</Status>
</Item>
<Item>
<DeviceID>12010100001370000011</DeviceID>
<Name></Name>
<Manufacturer>Hikvision</Manufacturer>
<Model>AudioOut</Model>
<Owner>Owner</Owner>
<CivilCode>3101150000</CivilCode>
<Address>Address</Address>
<Parental>0</Parental>
<ParentID>12010100001320000011</ParentID>
<SafetyWay>0</SafetyWay>
<RegisterWay>1</RegisterWay>
<Secrecy>0</Secrecy>
<Status>ON</Status>
</Item>
</DeviceList>
</Response>"#;

        let channels = adapter.parse_catalog_response(body);

        assert_eq!(channels.len(), 2);

        assert_eq!(channels[0].device_id, "12010100001310000011");
        assert_eq!(channels[0].name, "Camera 01");
        assert_eq!(channels[0].manufacturer, Some("Hikvision".to_string()));
        assert_eq!(channels[0].model, Some("IP Camera".to_string()));
        assert_eq!(channels[0].status, "ON");
        assert!(!channels[0].parental);
        assert_eq!(
            channels[0].parent_id,
            Some("31011500001000000001".to_string())
        );
        assert_eq!(channels[0].civil_code, Some("3101150000".to_string()));

        assert_eq!(channels[1].device_id, "12010100001370000011");
        assert_eq!(channels[1].name, "");
        assert_eq!(
            channels[1].parent_id,
            Some("12010100001320000011".to_string())
        );
    }

    #[test]
    fn test_build_alarm_subscribe_request() {
        use std::sync::Once;
        static SETUP: Once = Once::new();
        SETUP.call_once(|| {
            crate::protocol::gb28181::set_gb28181_platform_config(
                "31011500001000000001".to_string(),
                "3101150000".to_string(),
                "192.168.1.100".to_string(),
                5060,
            );
        });

        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let request = adapter.build_alarm_subscribe_request(
            "12010100001320000011",
            "192.168.1.211",
            5060,
            "call-id-123",
            "from-tag-1",
            None,
            7,
            3600,
        );

        assert!(request
            .starts_with("SUBSCRIBE sip:12010100001320000011@192.168.1.211:5060 SIP/2.0\r\n"));
        assert!(request.contains("Call-ID: call-id-123\r\n"));
        assert!(request.contains("CSeq: 7 SUBSCRIBE\r\n"));
        assert!(request.contains("Event: presence\r\n"));
        assert!(request.contains("Expires: 3600\r\n"));
        assert!(request.contains("Content-Type: Application/MANSCDP+xml\r\n"));
        assert!(request.contains("<CmdType>Alarm</CmdType>"));
        assert!(!request.contains("Event: alarm\r\n"));
    }

    #[test]
    fn test_build_guard_control_xml() {
        let xml = Gb28181Adapter::build_guard_control_xml("12010100001320000011", 7);

        assert!(xml.contains("<CmdType>DeviceControl</CmdType>"));
        assert!(xml.contains("<SN>7</SN>"));
        assert!(xml.contains("<DeviceID>12010100001320000011</DeviceID>"));
        assert!(xml.contains("<GuardCmd>SetGuard</GuardCmd>"));
    }

    #[tokio::test]
    async fn test_arm_device_guard_sends_set_guard_message() {
        use tokio::io::AsyncReadExt;

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.remote_addr = Some("192.168.1.211:5060".parse().unwrap());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, accepted) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let client = client.unwrap();
        let (server, _peer) = accepted.unwrap();
        let (_server_read, write_half) = server.into_split();
        adapter.set_tcp_write(write_half);

        adapter.arm_device_guard().await.unwrap();

        let mut client_read = client.into_split().0;
        let mut buf = vec![0u8; 4096];
        let n = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client_read.read(&mut buf),
        )
        .await
        .unwrap()
        .unwrap();
        let sent = String::from_utf8_lossy(&buf[..n]);
        assert!(
            sent.starts_with("MESSAGE sip:12010100001320000011@192.168.1.211:5060 SIP/2.0"),
            "got: {}",
            sent
        );
        assert!(sent.contains("<CmdType>DeviceControl</CmdType>"), "got: {}", sent);
        assert!(sent.contains("<DeviceID>12010100001320000011</DeviceID>"), "got: {}", sent);
        assert!(sent.contains("<GuardCmd>SetGuard</GuardCmd>"), "got: {}", sent);
    }

    #[tokio::test]
    async fn test_device_control_response_is_acknowledged_without_event() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_id = Some(5);
        adapter.transport = TransportType::Udp;
        adapter.set_registration_state(RegistrationState::Registered);

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/UDP 192.168.1.211:5060;branch=z9hG4bKdc1".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001320000011@3101150000>;tag=devtag".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:31011500001000000001@192.168.1.7:5060>;tag=platform".to_string(),
            ),
            ("Call-ID".to_string(), "dc-call-1".to_string()),
            ("CSeq".to_string(), "20 MESSAGE".to_string()),
        ];
        let body = r#"<?xml version="1.0" encoding="GB2312"?>
<Response>
<CmdType>DeviceControl</CmdType>
<SN>7</SN>
<DeviceID>12010100001320000011</DeviceID>
<Result>OK</Result>
</Response>"#;

        let (event, response) = adapter.handle_message(&headers, body).await;

        assert!(event.is_none(), "DeviceControl response must not become an event: {:?}", event);
        let response = response.expect("DeviceControl response must be acknowledged");
        assert!(response.starts_with("SIP/2.0 200 OK\r\n"), "got: {}", response);
        assert!(response.contains("Call-ID: dc-call-1\r\n"), "got: {}", response);
        assert!(
            response.contains("Contact: <sip:31011500001000000001@0.0.0.0:5061;transport=udp>\r\n"),
            "got: {}",
            response
        );
    }

    #[test]
    fn test_platform_contact_uri_follows_signaling_transport() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        adapter.transport = TransportType::Tcp;
        assert_eq!(
            adapter.platform_contact_uri(),
            "sip:31011500001000000001@0.0.0.0:5060;transport=tcp"
        );

        adapter.transport = TransportType::Udp;
        assert_eq!(
            adapter.platform_contact_uri(),
            "sip:31011500001000000001@0.0.0.0:5061;transport=udp"
        );
    }

    #[test]
    fn test_alarm_subscribe_contact_carries_signaling_transport() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        adapter.transport = TransportType::Tcp;
        let tcp = adapter.build_alarm_subscribe_request(
            "12010100001320000011",
            "192.168.1.211",
            5060,
            "cid-tcp",
            "ftag",
            None,
            1,
            3600,
        );
        assert!(
            tcp.contains("Contact: <sip:31011500001000000001@0.0.0.0:5060;transport=tcp>\r\n"),
            "got: {}",
            tcp
        );

        adapter.transport = TransportType::Udp;
        let udp = adapter.build_alarm_subscribe_request(
            "12010100001320000011",
            "192.168.1.211",
            5060,
            "cid-udp",
            "ftag",
            None,
            1,
            3600,
        );
        assert!(
            udp.contains("Contact: <sip:31011500001000000001@0.0.0.0:5061;transport=udp>\r\n"),
            "got: {}",
            udp
        );
    }

    #[test]
    fn test_platform_message_contact_carries_signaling_transport() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.remote_addr = Some("192.168.1.211:5060".parse().unwrap());

        adapter.transport = TransportType::Tcp;
        let tcp = adapter.build_ptz_message("12010100001320000011", "<Control/>");
        assert!(
            tcp.contains("Contact: <sip:31011500001000000001@0.0.0.0:5060;transport=tcp>\r\n"),
            "got: {}",
            tcp
        );

        adapter.transport = TransportType::Udp;
        let udp = adapter.build_ptz_message("12010100001320000011", "<Control/>");
        assert!(
            udp.contains("Contact: <sip:31011500001000000001@0.0.0.0:5061;transport=udp>\r\n"),
            "got: {}",
            udp
        );
    }

    #[test]
    fn test_catalog_query_contact_carries_signaling_transport() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.remote_addr = Some("192.168.1.211:5060".parse().unwrap());
        adapter.transport = TransportType::Tcp;

        let message = String::from_utf8(adapter.build_catalog_query()).unwrap();
        assert!(
            message.contains("Contact: <sip:31011500001000000001@0.0.0.0:5060;transport=tcp>\r\n"),
            "got: {}",
            message
        );
    }

    #[tokio::test]
    async fn test_subscribe_ok_response_contact_carries_signaling_transport() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_id = Some(5);
        adapter.transport = TransportType::Tcp;
        adapter.set_registration_state(RegistrationState::Registered);

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/TCP 192.168.1.211:51387;branch=z9hG4bKsub1".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001320000011@3101150000>;tag=dev1".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:31011500001000000001@192.168.1.7:5060>".to_string(),
            ),
            ("Call-ID".to_string(), "sub-call-1".to_string()),
            ("CSeq".to_string(), "21 SUBSCRIBE".to_string()),
            ("Event".to_string(), "presence".to_string()),
            ("Expires".to_string(), "3600".to_string()),
        ];

        let (_event, response) = adapter.handle_subscribe(&headers, "").await;
        let response = response.expect("SUBSCRIBE must be acknowledged");
        assert!(
            response.contains("Contact: <sip:31011500001000000001@0.0.0.0:5060;transport=tcp>\r\n"),
            "got: {}",
            response
        );
    }

    #[test]
    fn test_parse_alarm_start_carries_alarm_id_and_local_time() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("34020000001320000001".to_string());
        adapter.device_id = Some(7);

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify>
  <CmdType>Alarm</CmdType>
  <SN>2001</SN>
  <DeviceID>34020000001320000001</DeviceID>
  <AlarmPriority>2</AlarmPriority>
  <AlarmMethod>5</AlarmMethod>
  <AlarmTime>2026-11-15T10:00:00</AlarmTime>
  <AlarmDescription>移动侦测报警开始</AlarmDescription>
  <AlarmInfo>
    <AlarmType>MotionDetect</AlarmType>
    <AlarmID>alarm-20261115-0001</AlarmID>
    <AlarmStatus>Start</AlarmStatus>
    <AlarmStartTime>2026-11-15T10:00:00</AlarmStartTime>
  </AlarmInfo>
</Notify>"#;

        let event = adapter.parse_alarm_event(body).expect("alarm event");
        let expected = chrono::Local
            .with_ymd_and_hms(2026, 11, 15, 10, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        match event {
            SignalEvent::Alarm {
                alarm_id,
                channel_tag,
                alarm_type,
                alarm_method,
                alarm_priority,
                timestamp,
                ..
            } => {
                assert_eq!(alarm_id.as_deref(), Some("alarm-20261115-0001"));
                assert_eq!(channel_tag.as_deref(), Some("34020000001320000001"));
                assert_eq!(alarm_type, "motion");
                assert_eq!(alarm_method, Some(5));
                assert_eq!(alarm_priority, Some(2));
                assert_eq!(timestamp, expected);
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_parse_alarm_continue_is_still_a_raised_alarm() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("34020000001320000001".to_string());
        adapter.device_id = Some(7);

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify>
  <CmdType>Alarm</CmdType>
  <SN>2002</SN>
  <DeviceID>34020000001320000001</DeviceID>
  <AlarmPriority>2</AlarmPriority>
  <AlarmMethod>5</AlarmMethod>
  <AlarmTime>2026-11-15T10:00:30</AlarmTime>
  <AlarmDescription>移动侦测报警持续</AlarmDescription>
  <AlarmInfo>
    <AlarmType>MotionDetect</AlarmType>
    <AlarmID>alarm-20261115-0001</AlarmID>
    <AlarmStatus>Continue</AlarmStatus>
  </AlarmInfo>
</Notify>"#;

        let event = adapter.parse_alarm_event(body).expect("alarm event");
        let expected = chrono::Local
            .with_ymd_and_hms(2026, 11, 15, 10, 0, 30)
            .unwrap()
            .with_timezone(&Utc);
        match event {
            SignalEvent::Alarm {
                alarm_id,
                timestamp,
                ..
            } => {
                assert_eq!(alarm_id.as_deref(), Some("alarm-20261115-0001"));
                assert_eq!(timestamp, expected);
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_parse_alarm_end_returns_recovered_event() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("34020000001320000001".to_string());
        adapter.device_id = Some(7);

        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Notify>
  <CmdType>Alarm</CmdType>
  <SN>2004</SN>
  <DeviceID>34020000001320000001</DeviceID>
  <AlarmPriority>2</AlarmPriority>
  <AlarmMethod>5</AlarmMethod>
  <AlarmTime>2026-11-15T10:01:30</AlarmTime>
  <AlarmDescription>移动侦测报警结束</AlarmDescription>
  <AlarmInfo>
    <AlarmType>MotionDetect</AlarmType>
    <AlarmID>alarm-20261115-0001</AlarmID>
    <AlarmStatus>End</AlarmStatus>
    <AlarmStartTime>2026-11-15T10:00:00</AlarmStartTime>
    <AlarmEndTime>2026-11-15T10:01:30</AlarmEndTime>
  </AlarmInfo>
</Notify>"#;

        let event = adapter.parse_alarm_event(body).expect("alarm event");
        let expected = chrono::Local
            .with_ymd_and_hms(2026, 11, 15, 10, 1, 30)
            .unwrap()
            .with_timezone(&Utc);
        match event {
            SignalEvent::AlarmRecovered {
                device_tag,
                channel_tag,
                alarm_type,
                timestamp,
                ..
            } => {
                assert_eq!(device_tag, "34020000001320000001");
                assert_eq!(channel_tag.as_deref(), Some("34020000001320000001"));
                assert_eq!(alarm_type, "motion");
                assert_eq!(timestamp, expected);
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_parse_alarm_channel_id_wins_over_device_id() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("34020000001320000001".to_string());
        adapter.device_id = Some(7);

        let body = r#"<Notify>
  <CmdType>Alarm</CmdType>
  <DeviceID>34020000001320000001</DeviceID>
  <ChannelID>34020000001370000001</ChannelID>
  <AlarmTime>2026-11-15T10:00:00</AlarmTime>
  <AlarmInfo><AlarmType>MotionDetect</AlarmType></AlarmInfo>
</Notify>"#;

        let event = adapter.parse_alarm_event(body).expect("alarm event");
        match event {
            SignalEvent::Alarm { channel_tag, .. } => {
                assert_eq!(channel_tag.as_deref(), Some("34020000001370000001"));
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_parse_alarm_event_motion_detection() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_id = Some(42);

        let body = r#"<?xml version="1.0" encoding="GB2312"?>
<Notify>
  <CmdType>Alarm</CmdType>
  <SN>1</SN>
  <DeviceID>12010100001310000011</DeviceID>
  <AlarmPriority>4</AlarmPriority>
  <AlarmTime>2026-11-04T10:00:00</AlarmTime>
  <AlarmMethod>5</AlarmMethod>
  <AlarmDescription>Motion detected</AlarmDescription>
  <Info><AlarmType>2</AlarmType></Info>
</Notify>"#;

        let event = adapter.parse_alarm_event(body).expect("alarm event");
        match event {
            SignalEvent::Alarm {
                device_id,
                channel_tag,
                alarm_type,
                message,
                ..
            } => {
                assert_eq!(device_id, "42");
                assert_eq!(channel_tag, Some("12010100001310000011".to_string()));
                assert_eq!(alarm_type, "motion");
                assert_eq!(message, "Motion detected");
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_parse_hikvision_vmd_notify_uses_device_id_as_video_channel() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_id = Some(5);

        let body = r#"<?xml version="1.0" encoding="GB2312"?>
<Notify>
<CmdType>Alarm</CmdType>
<SN>145</SN>
<DeviceID>12010100001320000011</DeviceID>
<AlarmPriority>4</AlarmPriority>
<AlarmMethod>5</AlarmMethod>
<AlarmTime>2026-12-19T20:18:19</AlarmTime>
<Info>
<AlarmType>2</AlarmType>
</Info>
</Notify>"#;

        let event = adapter.parse_alarm_event(body).expect("alarm event");
        match event {
            SignalEvent::Alarm {
                device_id,
                device_tag,
                channel_tag,
                alarm_type,
                alarm_method,
                alarm_priority,
                alarm_id,
                message,
                ..
            } => {
                assert_eq!(device_id, "5");
                assert_eq!(device_tag.as_deref(), Some("12010100001320000011"));
                assert_eq!(channel_tag.as_deref(), Some("12010100001320000011"));
                assert_eq!(alarm_type, "motion");
                assert_eq!(alarm_method, Some(5));
                assert_eq!(alarm_priority, Some(4));
                assert_eq!(alarm_id, None);
                assert_eq!(message, "");
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_alarm_subscription_is_needed_when_channel_changed_or_subscription_gone() {
        let alarm = "12010100001340000011";

        assert!(
            Gb28181Adapter::alarm_subscription_needed(None, alarm, false),
            "first catalog: no channel known yet"
        );
        assert!(
            Gb28181Adapter::alarm_subscription_needed(Some(alarm), alarm, false),
            "device terminated the subscription: it has to be re-established"
        );
        assert!(
            Gb28181Adapter::alarm_subscription_needed(Some("12010100001370000011"), alarm, true),
            "the device advertises another alarm channel"
        );
        assert!(
            !Gb28181Adapter::alarm_subscription_needed(Some(alarm), alarm, true),
            "the subscription is still alive: subscribing again would be noise"
        );
    }

    #[test]
    fn test_alarm_channel_detected_from_catalog() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        let body = r#"<Response><CmdType>Catalog</CmdType><SN>1</SN>
<DeviceID>12010100001320000011</DeviceID><SumNum>3</SumNum>
<DeviceList Num="3">
<Item><DeviceID>12010100001320000011</DeviceID><Status>ON</Status></Item>
<Item><DeviceID>12010100001340000011</DeviceID><Status>ON</Status></Item>
<Item><DeviceID>12010100001370000011</DeviceID><Status>ON</Status></Item>
</DeviceList></Response>"#;

        let channels = adapter.parse_catalog_response(body);
        assert_eq!(channels.len(), 3);
        assert_eq!(
            Gb28181Adapter::alarm_channel_of(&channels).as_deref(),
            Some("12010100001340000011")
        );
    }

    #[test]
    fn test_alarm_subscribe_targets_alarm_channel() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.alarm_channel_tag = Some("12010100001340000011".to_string());

        let request = adapter.build_alarm_subscribe_request(
            &adapter.alarm_subscribe_target(),
            "192.168.1.211",
            5060,
            "callid",
            "fromtag",
            None,
            2,
            3600,
        );

        assert!(
            request.starts_with("SUBSCRIBE sip:12010100001340000011@192.168.1.211:5060 SIP/2.0")
        );
        assert!(request.contains("<DeviceID>12010100001340000011</DeviceID>"));
    }

    #[test]
    fn test_alarm_subscribe_falls_back_to_device_tag() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());

        assert_eq!(
            adapter.alarm_subscribe_target(),
            "12010100001320000011".to_string()
        );
    }

    #[tokio::test]
    async fn test_notify_alarm_resolves_device_without_prior_register() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        // 报警可能先于 REGISTER 到达（例如设备在 UDP 流程上直接推送告警）
        assert!(adapter.device_tag.is_none());

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/TCP 192.168.1.211:5060;branch=z9hG4bKnotify".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001320000011@192.168.1.211:5060>;tag=devtag".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:31011500001000000001@3101150000>".to_string(),
            ),
            ("Call-ID".to_string(), "notify-call-2".to_string()),
            ("CSeq".to_string(), "1 NOTIFY".to_string()),
        ];
        let body = r#"<Notify>
  <CmdType>Alarm</CmdType>
  <DeviceID>12010100001340000011</DeviceID>
  <AlarmTime>2026-12-19 10:58:47</AlarmTime>
  <AlarmDescription>移动侦测报警开始</AlarmDescription>
  <AlarmInfo><AlarmType>MotionDetect</AlarmType></AlarmInfo>
</Notify>"#;

        let (event, _response) = adapter.handle_notify(&headers, body).await;

        match event {
            Some(SignalEvent::Alarm {
                device_tag,
                channel_tag,
                alarm_type,
                ..
            }) => {
                assert_eq!(device_tag.as_deref(), Some("12010100001320000011"));
                assert_eq!(channel_tag.as_deref(), Some("12010100001340000011"));
                assert_eq!(alarm_type, "motion");
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_handle_notify_alarm_returns_event_and_200() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001310000011".to_string());
        adapter.device_id = Some(42);
        adapter.transport = TransportType::Udp;

        let headers = vec![
            (
                "Via".to_string(),
                "SIP/2.0/UDP 192.168.1.211:5060;branch=z9hG4bKnotify".to_string(),
            ),
            (
                "From".to_string(),
                "<sip:12010100001310000011@192.168.1.211:5060>;tag=devtag".to_string(),
            ),
            (
                "To".to_string(),
                "<sip:31011500001000000001@192.168.1.100:5060>;tag=platform".to_string(),
            ),
            ("Call-ID".to_string(), "notify-call-1".to_string()),
            ("CSeq".to_string(), "1 NOTIFY".to_string()),
            ("Event".to_string(), "presence".to_string()),
            (
                "Subscription-State".to_string(),
                "active;expires=3600".to_string(),
            ),
        ];
        let body = r#"<?xml version="1.0" encoding="GB2312"?>
<Notify>
  <CmdType>Alarm</CmdType>
  <SN>1</SN>
  <DeviceID>12010100001310000011</DeviceID>
  <AlarmPriority>4</AlarmPriority>
  <AlarmMethod>5</AlarmMethod>
  <AlarmDescription>Motion detected</AlarmDescription>
  <Info><AlarmType>2</AlarmType></Info>
</Notify>"#;

        let (event, response) = adapter.handle_notify(&headers, body).await;
        let response = response.expect("NOTIFY must be acknowledged");
        assert!(response.starts_with("SIP/2.0 200 OK\r\n"));
        assert!(response.contains("Call-ID: notify-call-1\r\n"));
        assert!(response.contains("CSeq: 1 NOTIFY\r\n"));

        match event.expect("alarm event") {
            SignalEvent::Alarm { alarm_type, .. } => assert_eq!(alarm_type, "motion"),
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_parse_alarm_event_normalizes_gb_alarm_types() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_id = Some(5);

        let event_of = |body: &str| {
            adapter
                .parse_alarm_event(body)
                .expect("alarm event")
        };

        let video_abnormal = r#"<Notify><CmdType>Alarm</CmdType><DeviceID>12010100001320000011</DeviceID>
            <AlarmMethod>5</AlarmMethod><Info><AlarmType>11</AlarmType></Info></Notify>"#;
        match event_of(video_abnormal) {
            SignalEvent::Alarm { alarm_type, .. } => assert_eq!(alarm_type, "video_abnormal"),
            other => panic!("unexpected event: {:?}", other),
        }

        let device_alarm_without_type = r#"<Notify><CmdType>Alarm</CmdType><DeviceID>12010100001320000011</DeviceID>
            <AlarmMethod>2</AlarmMethod></Notify>"#;
        match event_of(device_alarm_without_type) {
            SignalEvent::Alarm { alarm_type, .. } => assert_eq!(alarm_type, "external"),
            other => panic!("unexpected event: {:?}", other),
        }

        let device_tamper = r#"<Notify><CmdType>Alarm</CmdType><DeviceID>12010100001320000011</DeviceID>
            <AlarmMethod>2</AlarmMethod><Info><AlarmType>2</AlarmType></Info></Notify>"#;
        match event_of(device_tamper) {
            SignalEvent::Alarm { alarm_type, .. } => assert_eq!(alarm_type, "device_tamper"),
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_subscription_key_distinguishes_direction() {
        assert_eq!(
            Gb28181Adapter::subscription_key(SubscriptionDirection::Outbound, 42, "alarm"),
            "out:42:alarm"
        );
        assert_eq!(
            Gb28181Adapter::subscription_key(SubscriptionDirection::Inbound, 42, "presence"),
            "in:42:presence"
        );
    }

    #[test]
    fn test_apply_subscribe_response_sets_to_tag() {
        use std::collections::HashMap;

        let mut subs = HashMap::new();
        let key = Gb28181Adapter::subscription_key(SubscriptionDirection::Outbound, 42, "alarm");
        subs.insert(
            key.clone(),
            Subscription {
                event_type: "alarm".to_string(),
                expires: 3600,
                created_at: chrono::Utc::now(),
                direction: SubscriptionDirection::Outbound,
                call_id: "cid-1".to_string(),
                from_tag: Some("ftag".to_string()),
                to_tag: None,
                cseq: 1,
                remote_host: "192.168.1.211".to_string(),
                remote_port: 5060,
            },
        );

        Gb28181Adapter::apply_subscribe_response(&mut subs, "cid-1", "devtag");
        assert_eq!(
            subs.get(&key).and_then(|sub| sub.to_tag.clone()),
            Some("devtag".to_string())
        );

        Gb28181Adapter::apply_subscribe_response(&mut subs, "other-call", "ignored");
        assert_eq!(
            subs.get(&key).and_then(|sub| sub.to_tag.clone()),
            Some("devtag".to_string())
        );
    }

    #[test]
    fn test_due_subscriptions_only_returns_outbound_and_expired_half() {
        use chrono::{Duration, Utc};
        use std::collections::HashMap;

        let now = Utc::now();
        let mut subs = HashMap::new();
        subs.insert(
            "out:1:alarm".to_string(),
            Subscription {
                event_type: "alarm".to_string(),
                expires: 3600,
                created_at: now - Duration::seconds(1900),
                direction: SubscriptionDirection::Outbound,
                call_id: "cid-1".to_string(),
                from_tag: Some("ftag".to_string()),
                to_tag: Some("dtag".to_string()),
                cseq: 1,
                remote_host: "192.168.1.211".to_string(),
                remote_port: 5060,
            },
        );
        subs.insert(
            "out:1:catalog".to_string(),
            Subscription {
                event_type: "catalog".to_string(),
                expires: 3600,
                created_at: now - Duration::seconds(10),
                direction: SubscriptionDirection::Outbound,
                call_id: "cid-2".to_string(),
                from_tag: Some("ftag".to_string()),
                to_tag: Some("dtag".to_string()),
                cseq: 1,
                remote_host: "192.168.1.211".to_string(),
                remote_port: 5060,
            },
        );
        subs.insert(
            "in:1:presence".to_string(),
            Subscription {
                event_type: "presence".to_string(),
                expires: 3600,
                created_at: now - Duration::seconds(1900),
                direction: SubscriptionDirection::Inbound,
                call_id: "cid-3".to_string(),
                from_tag: Some("ftag".to_string()),
                to_tag: None,
                cseq: 1,
                remote_host: "192.168.1.211".to_string(),
                remote_port: 5060,
            },
        );

        let due = Gb28181Adapter::due_subscriptions(&subs, now);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, "out:1:alarm");
    }

    #[tokio::test]
    async fn test_trait_cleanup_expired_subscriptions_removes_expired() {
        use chrono::{Duration, Utc};

        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        adapter.subscriptions.write().await.insert(
            "out:1:alarm".to_string(),
            Subscription {
                event_type: "alarm".to_string(),
                expires: 10,
                created_at: Utc::now() - Duration::seconds(30),
                direction: SubscriptionDirection::Outbound,
                call_id: "cid".to_string(),
                from_tag: Some("ftag".to_string()),
                to_tag: Some("dtag".to_string()),
                cseq: 1,
                remote_host: "192.168.1.211".to_string(),
                remote_port: 5060,
            },
        );

        let removed = SignalAdapter::cleanup_expired_subscriptions(&adapter).await;
        assert_eq!(removed, 1);
        assert!(adapter.subscriptions.read().await.is_empty());
    }

    #[tokio::test]
    async fn test_refresh_expiring_subscriptions_sends_refresh_request() {
        use chrono::{Duration, Utc};
        use tokio::io::AsyncReadExt;

        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());
        adapter.device_id = Some(42);
        adapter.transport = TransportType::Tcp;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let client = connect_result.unwrap();
        let (mut server, _) = accept_result.unwrap();
        let (_read_half, write_half) = client.into_split();
        adapter.write = Some(Arc::new(tokio::sync::RwLock::new(write_half)));

        adapter.subscriptions.write().await.insert(
            Gb28181Adapter::subscription_key(SubscriptionDirection::Outbound, 42, "alarm"),
            Subscription {
                event_type: "alarm".to_string(),
                expires: 3600,
                created_at: Utc::now() - Duration::seconds(1800),
                direction: SubscriptionDirection::Outbound,
                call_id: "cid".to_string(),
                from_tag: Some("ftag".to_string()),
                to_tag: Some("dtag".to_string()),
                cseq: 3,
                remote_host: "192.168.1.211".to_string(),
                remote_port: 5060,
            },
        );

        let refreshed = SignalAdapter::refresh_expiring_subscriptions(&mut adapter).await;
        assert_eq!(refreshed, 1);

        let mut buf = vec![0u8; 2048];
        let read = server.read(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf[..read]);
        assert!(text.starts_with("SUBSCRIBE sip:"), "got: {}", text);
        assert!(text.contains("CSeq: 4 SUBSCRIBE\r\n"), "got: {}", text);
        assert!(text.contains("Call-ID: cid\r\n"), "got: {}", text);
        assert!(text.contains(";tag=dtag\r\n"), "got: {}", text);
    }

    #[test]
    fn test_build_sdp_uses_gb28181_clock_rate_and_decimal_ssrc() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let sdp = adapter.build_sdp(
            "31011500001000000001",
            "192.168.1.7",
            33050,
            "1320000011",
            None,
            None,
            None,
            RtpTransport::Udp,
        );

        assert!(
            sdp.contains("f=v/PS/90000/25/1/2048\r\n"),
            "GB28181 SDP must use the 90000 clock rate: {}",
            sdp
        );
        assert!(
            sdp.contains("y=1320000011\r\n"),
            "GB28181 SDP must carry the decimal SSRC: {}",
            sdp
        );
    }

    #[test]
    fn test_build_sdp_tcp_media_offers_tcp_transport_with_passive_setup() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let sdp = adapter.build_sdp(
            "31011500001000000001",
            "192.168.1.7",
            33050,
            "1320000011",
            None,
            None,
            None,
            RtpTransport::TcpPassive,
        );

        assert!(
            sdp.contains("m=video 33050 TCP/RTP/AVP 96\r\n"),
            "TCP media must be negotiated as TCP/RTP/AVP: {}",
            sdp
        );
        assert!(
            sdp.contains("a=setup:passive\r\n"),
            "The platform listens on the TCP port and the device connects: {}",
            sdp
        );
        assert!(
            !sdp.contains("a=rtcp:"),
            "RTCP shares the TCP connection, there is no separate RTCP port: {}",
            sdp
        );
    }

    #[test]
    fn test_build_sdp_udp_media_keeps_the_rtcp_port() {
        let deps = ProtocolDeps::for_test();
        let adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        let sdp = adapter.build_sdp(
            "31011500001000000001",
            "192.168.1.7",
            33050,
            "1320000011",
            None,
            None,
            None,
            RtpTransport::Udp,
        );

        assert!(
            sdp.contains("m=video 33050 RTP/AVP 96\r\n"),
            "UDP media must stay RTP/AVP: {}",
            sdp
        );
        assert!(
            sdp.contains("a=rtcp:33051\r\n"),
            "UDP media needs the neighbouring RTCP port: {}",
            sdp
        );
        assert!(
            !sdp.contains("a=setup:"),
            "UDP media must not carry a setup attribute: {}",
            sdp
        );
    }

    #[test]
    fn test_resolve_media_transport_follows_the_signaling_connection() {
        assert_eq!(
            Gb28181Adapter::resolve_media_transport(None, TransportType::Tcp),
            RtpTransport::TcpPassive
        );
        assert_eq!(
            Gb28181Adapter::resolve_media_transport(None, TransportType::Udp),
            RtpTransport::Udp
        );
    }

    #[test]
    fn test_resolve_media_transport_honours_the_device_override() {
        let mut config = crate::domain::device::StreamConfig::default();

        config.media_transport = Some("udp".to_string());
        assert_eq!(
            Gb28181Adapter::resolve_media_transport(Some(&config), TransportType::Tcp),
            RtpTransport::Udp
        );

        config.media_transport = Some("tcp".to_string());
        assert_eq!(
            Gb28181Adapter::resolve_media_transport(Some(&config), TransportType::Udp),
            RtpTransport::TcpPassive
        );
    }

    #[test]
    fn test_resolve_media_transport_falls_back_to_udp_for_an_unknown_override() {
        let mut config = crate::domain::device::StreamConfig::default();
        config.media_transport = Some("carrier-pigeon".to_string());

        assert_eq!(
            Gb28181Adapter::resolve_media_transport(Some(&config), TransportType::Tcp),
            RtpTransport::Udp
        );
    }

    #[test]
    fn test_answered_media_transport_reads_the_media_line_of_the_answer() {
        let udp_answer = "v=0\r\nm=video 15060 RTP/AVP 96\r\na=sendonly\r\n";
        assert_eq!(
            Gb28181Adapter::answered_media_transport(udp_answer),
            Some(SetupMode::Udp)
        );

        let tcp_answer = "v=0\r\nm=video 15060 TCP/RTP/AVP 96\r\na=sendonly\r\na=setup:passive\r\n";
        assert_eq!(
            Gb28181Adapter::answered_media_transport(tcp_answer),
            Some(SetupMode::TcpPassive)
        );

        assert_eq!(Gb28181Adapter::answered_media_transport("v=0\r\n"), None);
    }

    #[test]
    fn test_subscription_needs_refresh_at_half_life() {
        use chrono::{Duration, Utc};

        let now = Utc::now();
        let sub = Subscription {
            event_type: "alarm".to_string(),
            expires: 3600,
            created_at: now - Duration::seconds(1799),
            direction: SubscriptionDirection::Outbound,
            call_id: "call-id".to_string(),
            from_tag: Some("from-tag".to_string()),
            to_tag: Some("to-tag".to_string()),
            cseq: 1,
            remote_host: "192.168.1.211".to_string(),
            remote_port: 5060,
        };

        assert!(!Gb28181Adapter::subscription_needs_refresh(&sub, now));

        let due = Subscription {
            created_at: now - Duration::seconds(1800),
            ..sub
        };
        assert!(Gb28181Adapter::subscription_needs_refresh(&due, now));
    }

    fn test_session() -> SubSession {
        SubSession {
            call_id: "call-id-1".to_string(),
            session_type: SessionType::Play,
            device_tag: "12010100001320000011".to_string(),
            seq: 4,
            channel_id: "12010100001320000011".to_string(),
            stream_key: "stream-key".to_string(),
            media_server_name: "zlmediakit-1".to_string(),
            from_uri: "31011500001000000001@192.168.1.7:5060".to_string(),
            to_uri: "12010100001320000011@192.168.1.211:5060".to_string(),
            from_tag: "from-tag".to_string(),
            to_tag: Some("to-tag".to_string()),
            via_branch: "z9hG4bK1234567".to_string(),
            server_ip: "10.0.0.9".to_string(),
            signaling_ip: "192.168.1.7".to_string(),
            server_port: 5060,
            transport: TransportType::Tcp,
            device_host: "192.168.1.211".to_string(),
            device_port: 5060,
            rtp_port: 33050,
            media_transport: RtpTransport::TcpPassive,
            udp_fallback_used: false,
            playback_range: None,
            state: SubSessionState::Pending,
            retry_count: 0,
            max_retries: 3,
            device_nated_ip: None,
            device_nated_port: None,
            node_id: None,
        }
    }

    #[test]
    fn test_gb28181_ssrc_is_the_ten_digit_decimal_code() {
        assert_eq!(
            Gb28181Adapter::gb28181_ssrc("12010100001320000011"),
            "1320000011"
        );
        assert_eq!(
            Gb28181Adapter::gb28181_ssrc("12010100001370000011"),
            "1370000011"
        );
        assert_eq!(Gb28181Adapter::gb28181_ssrc("123"), "0000000123");
        assert_eq!(Gb28181Adapter::gb28181_ssrc(""), "0000000000");
        assert_eq!(Gb28181Adapter::gb28181_ssrc("no-digits"), "0000000000");
    }

    #[test]
    fn test_signaling_via_matches_the_transport_of_the_connection() {
        assert_eq!(
            Gb28181Adapter::signaling_via(
                TransportType::Tcp,
                "192.168.1.7",
                5060,
                "z9hG4bK1234567"
            ),
            "SIP/2.0/TCP 192.168.1.7:5060;branch=z9hG4bK1234567;rport"
        );
        assert_eq!(
            Gb28181Adapter::signaling_via(
                TransportType::Udp,
                "192.168.1.7",
                5061,
                "z9hG4bK1234567"
            ),
            "SIP/2.0/UDP 192.168.1.7:5061;branch=z9hG4bK1234567;rport"
        );
    }

    #[tokio::test]
    async fn test_signaling_transport_follows_the_registration_connection() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));

        adapter
            .set_udp_peer("192.168.1.211:5060".parse().unwrap())
            .await
            .unwrap();
        assert_eq!(adapter.signaling_transport(), TransportType::Udp);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connect_result, accept_result) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let client = connect_result.unwrap();
        let (_read_half, write_half) = client.into_split();
        adapter.set_tcp_write(write_half);

        assert_eq!(adapter.signaling_transport(), TransportType::Tcp);
    }

    #[test]
    fn test_ack_via_uses_the_platform_signaling_address() {
        let session = test_session();

        let ack = Gb28181Adapter::build_ack_message(
            &session,
            "sip:12010100001320000011@192.168.1.211:5060",
            "12010100001320000011@192.168.1.211:5060",
            "to-tag",
        );

        assert!(
            ack.contains("Via: SIP/2.0/TCP 192.168.1.7:5060;branch=z9hG4bK1234567;rport"),
            "the ACK must be sent from the platform signaling address: {}",
            ack
        );
        assert!(
            !ack.contains("10.0.0.9"),
            "the media server address must not be used as signaling address: {}",
            ack
        );
        assert!(ack.contains("CSeq: 4 ACK"), "got: {}", ack);
    }

    #[test]
    fn test_bye_uses_the_session_transport_and_a_higher_cseq() {
        let mut session = test_session();
        session.transport = TransportType::Udp;
        session.server_port = 5061;

        let bye = Gb28181Adapter::build_bye_message(&session);

        assert!(
            bye.contains("Via: SIP/2.0/UDP 192.168.1.7:5061;branch="),
            "the BYE must use the transport and port of the session: {}",
            bye
        );
        assert!(
            bye.contains("CSeq: 5 BYE"),
            "the BYE CSeq must be higher than the INVITE CSeq: {}",
            bye
        );
        assert!(bye.contains("Call-ID: call-id-1"), "got: {}", bye);
    }

    #[test]
    fn test_401_response_echoes_the_contact_header() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());

        let req = RequestHeaders {
            from_uri: "sip:12010100001320000011@3101150000".to_string(),
            from_tag: Some("from_tag_123".to_string()),
            to_uri: "sip:31011500001000000001@3101150000".to_string(),
            to_tag: "to_tag_456".to_string(),
            call_id: "call_id_789".to_string(),
            cseq: "1 REGISTER".to_string(),
            via_branch: "z9hG4bKbranch".to_string(),
            contact: Some("<sip:12010100001320000011@192.168.1.211:5060>".to_string()),
        };

        let response = adapter.build_401_response(&req, "realm123");

        assert!(
            response.contains("Contact: <sip:12010100001320000011@192.168.1.211:5060>"),
            "got: {}",
            response
        );
    }

    #[test]
    fn test_register_ok_response_carries_the_contact() {
        let deps = ProtocolDeps::for_test();
        let mut adapter = Gb28181Adapter::new(deps, Arc::new(|_, _| {}), Arc::new(|_| {}));
        adapter.device_tag = Some("12010100001320000011".to_string());

        let req = RequestHeaders {
            from_uri: "sip:12010100001320000011@3101150000".to_string(),
            from_tag: Some("from_tag_123".to_string()),
            to_uri: "sip:31011500001000000001@3101150000".to_string(),
            to_tag: "to_tag_456".to_string(),
            call_id: "call_id_789".to_string(),
            cseq: "2 REGISTER".to_string(),
            via_branch: "z9hG4bKbranch".to_string(),
            contact: Some("<sip:12010100001320000011@192.168.1.211:5060>".to_string()),
        };

        let response = adapter.build_register_ok_response(&req);

        assert!(response.contains("SIP/2.0 200 OK"), "got: {}", response);
        assert!(
            response.contains("Contact: <sip:12010100001320000011@192.168.1.211:5060>"),
            "got: {}",
            response
        );
    }
}
