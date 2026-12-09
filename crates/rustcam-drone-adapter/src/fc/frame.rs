//! 逐帧的 MAVLink 组帧与解析。
//!
//! `mavlink` crate 把协议版本与签名密钥固定在连接状态上：一条连接只能讲一种
//! 变体，改版本或换密钥只能重建连接。这里把协议参数放到链路上——版本与
//! 签名在每帧决定，一条连接可以同时收发 V1 与 V2 帧，密钥也能在链路存活时
//! 更换。

use std::sync::Arc;

use ::mavlink::dialects::ardupilotmega::MavMessage;
use ::mavlink::{
    MavlinkReader, MavlinkVersion, MavHeader, MAVLinkMessageRaw, MAVLinkV1MessageRaw,
    MAVLinkV2MessageRaw, SigningConfig, SigningData,
};

use rustcam_drone_fc::link::LinkConfig;

/// MAVLink 1 start-of-frame marker.
pub const STX_V1: u8 = 0xFE;
/// MAVLink 2 start-of-frame marker.
pub const STX_V2: u8 = 0xFD;

/// Total length of the frame starting at `bytes[0]`, if its header is present.
///
/// Used to split an arbitrary byte buffer into frames before handing each one to
/// the reader. Returns `None` when `bytes` does not start with a complete MAVLink
/// header; callers must then wait for more input rather than treat it as garbage.
pub fn frame_len(bytes: &[u8]) -> Option<usize> {
    use ::mavlink::consts;

    let stx = *bytes.first()?;
    if bytes.len() <= consts::v2::INCOMPAT_FLAGS_OFFSET {
        return None;
    }
    let payload = usize::from(bytes[consts::PAYLOAD_LEN_OFFSET]);
    match stx {
        STX_V1 => Some(consts::STX_SIZE + consts::v1::HEADER_SIZE + payload + consts::CHECKSUM_SIZE),
        STX_V2 => {
            let flags = bytes[consts::v2::INCOMPAT_FLAGS_OFFSET];
            let header = consts::v2::MIN_HEADER_SIZE
                + if flags & consts::v2::IFLAG_SYSID32 != 0 {
                    consts::v2::SYSID32_EXTRA_HEADER_SIZE
                } else {
                    0
                };
            let signature = if flags & consts::v2::IFLAG_SIGNED != 0 {
                consts::v2::SIGNATURE_SIZE
            } else {
                0
            };
            Some(consts::STX_SIZE + header + payload + consts::CHECKSUM_SIZE + signature)
        }
        _ => None,
    }
}

/// 一条链路当前的协议参数：每帧怎么编、怎么验。
#[derive(Clone)]
pub struct FrameProtocol {
    /// `Some(V1)` 发 V1 帧；`None` 或 `Some(V2)` 发 V2 帧。
    version: Option<MavlinkVersion>,
    /// 签名数据；`None` = 该链路不签名。
    ///
    /// 同一个对象负责签名与验签：验签要记住时间戳窗口，重建对象会丢掉防重放状态。
    signing: Option<Arc<SigningData>>,
}

impl Default for FrameProtocol {
    fn default() -> FrameProtocol {
        FrameProtocol {
            version: None,
            signing: None,
        }
    }
}

impl FrameProtocol {
    /// 按平台分配的链路参数构造。
    pub fn new(link: &LinkConfig) -> FrameProtocol {
        FrameProtocol {
            version: link.version,
            signing: link.signing.map(|profile| {
                Arc::new(SigningData::from_config(SigningConfig::new(
                    profile.secret_key,
                    profile.link_id,
                    true,
                    link.allow_unsigned,
                )))
            }),
        }
    }

    /// 把一条消息编成一帧。
    pub fn encode(&self, header: &MavHeader, msg: &MavMessage) -> MAVLinkMessageRaw {
        match self.version {
            Some(MavlinkVersion::V1) => {
                let mut raw = MAVLinkV1MessageRaw::new();
                raw.serialize_message(*header, msg);
                MAVLinkMessageRaw::V1(raw)
            }
            _ => {
                let mut raw = MAVLinkV2MessageRaw::new();
                match &self.signing {
                    Some(signing) => {
                        raw.serialize_message_for_signing(*header, msg);
                        signing.sign_message(&mut raw);
                    }
                    None => {
                        raw.serialize_message(*header, msg);
                    }
                }
                MAVLinkMessageRaw::V2(raw)
            }
        }
    }

    /// 解析一帧并按当前密钥验签。
    ///
    /// 两个版本的帧都收：链路的版本是发帧的选择，不是收帧的限制。
    /// 验签不过的帧返回 `None`，调用方丢掉它继续等下一帧。
    pub fn decode(&self, bytes: &[u8]) -> Option<(MavHeader, MavMessage)> {
        let signing = self.signing.as_deref();
        let mut reader = MavlinkReader::new(bytes);
        match reader.read_any_message_signed::<MavMessage>(signing) {
            Ok((header, msg)) => Some((header, msg)),
            Err(_) => None,
        }
    }
}

/// 一帧的字节。
pub fn raw_bytes(raw: &MAVLinkMessageRaw) -> Vec<u8> {
    match raw {
        MAVLinkMessageRaw::V1(msg) => msg.raw_bytes().to_vec(),
        MAVLinkMessageRaw::V2(msg) => msg.raw_bytes().to_vec(),
    }
}

/// 解析一帧但不验签：先取出帧头里的 system id 才能找到该流用的密钥。
pub fn decode_unsigned(bytes: &[u8]) -> Option<(MavHeader, MavMessage)> {
    let mut reader = MavlinkReader::new(bytes);
    reader.read_any_message_signed::<MavMessage>(None).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mavlink::dialects::ardupilotmega::{
        MavAutopilot, MavModeFlag, MavState, MavType, HEARTBEAT_DATA,
    };
    use rustcam_drone_fc::link::SigningProfile;

    fn heartbeat() -> MavMessage {
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_PX4,
            base_mode: MavModeFlag::empty(),
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        })
    }

    fn header() -> MavHeader {
        MavHeader {
            system_id: 255,
            component_id: 190,
            sequence: 7,
        }
    }

    #[test]
    fn pinned_version_decides_the_frame_format() {
        let v1 = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V1),
            signing: None,
            allow_unsigned: true,
        });
        let raw = v1.encode(&header(), &heartbeat());
        assert_eq!(raw_bytes(&raw).first().copied(), Some(0xFE));

        let v2 = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V2),
            signing: None,
            allow_unsigned: true,
        });
        let raw = v2.encode(&header(), &heartbeat());
        assert_eq!(raw_bytes(&raw).first().copied(), Some(0xFD));
    }

    #[test]
    fn both_versions_decode_on_one_link() {
        let protocol = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V1),
            signing: None,
            allow_unsigned: true,
        });
        let v1 = protocol.encode(&header(), &heartbeat());
        let v2 = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V2),
            signing: None,
            allow_unsigned: true,
        })
        .encode(&header(), &heartbeat());

        assert!(protocol.decode(&raw_bytes(&v1)).is_some());
        assert!(protocol.decode(&raw_bytes(&v2)).is_some());
    }

    #[test]
    fn signed_frames_need_the_matching_key() {
        let key = [3u8; 32];
        let link = LinkConfig {
            version: Some(MavlinkVersion::V2),
            signing: Some(SigningProfile {
                secret_key: key,
                link_id: 0,
            }),
            allow_unsigned: false,
        };
        let protocol = FrameProtocol::new(&link);
        let raw = protocol.encode(&header(), &heartbeat());
        let bytes = raw_bytes(&raw);
        assert!(protocol.decode(&bytes).is_some());

        // 换一把密钥：验签不过。
        let other = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V2),
            signing: Some(SigningProfile {
                secret_key: [4u8; 32],
                link_id: 0,
            }),
            allow_unsigned: false,
        });
        assert!(other.decode(&bytes).is_none());
    }

    #[test]
    fn unsigned_frames_are_refused_when_signing_is_required() {
        let protocol = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V2),
            signing: Some(SigningProfile {
                secret_key: [5u8; 32],
                link_id: 0,
            }),
            allow_unsigned: false,
        });
        let unsigned = FrameProtocol::new(&LinkConfig {
            version: Some(MavlinkVersion::V2),
            signing: None,
            allow_unsigned: true,
        })
        .encode(&header(), &heartbeat());
        assert!(protocol.decode(&raw_bytes(&unsigned)).is_none());
    }
}
