//! 控制权仲裁（规则 §6.7）。
//!
//! 产品语义：飞行/云台是两个独立控制权；同一时刻同一设备同一类型只能有一个 holder。
//!
//! 仲裁必须「读-判断-写一次完成」，因此默认走 Redis Lua（`control.rs` 的 Lua 脚本见
//! `src/lua/`），跨实例互斥；Redis 不可用时降级为**进程内锁**并告警
//! （降级态只保证单实例互斥，见规则 §11.6 故障降级矩阵）。
//!
//! 关键规则：
//! - `acquire` 只在**无人持有或已过期**时成功，**不按优先级抢占**；
//! - `preempt` 才允许按优先级抢占，且要求优先级**严格更高**；
//! - 续约与释放只允许当前持有人；`force_release` 不受持有人限制。

use std::sync::Arc;

use rustcam_drone_core::event::DroneEvent;
use rustcam_drone_core::keys;
use rustcam_drone_core::metrics::names;

use crate::lease::LeaseScripts;
use crate::state::{AuditRecord, DroneState, LeaseRecord};

pub const CONTROL_FLIGHT: &str = "flight";
pub const CONTROL_GIMBAL: &str = "gimbal";

#[derive(Debug, Clone)]
pub struct LeaseOutcome {
    pub lease: LeaseRecord,
    pub granted: bool,
    pub reason: String,
    /// 抢占成功时为被抢占者（规则 §6.7）。
    pub preempted: String,
    /// 是否创建了交接请求（申请被拒并转交协商时为真）。
    pub pending: bool,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 控制权键：`control:{drone_tag}:{control_type}`（规则 §8.2）。
fn key(drone_tag: &str, control_type: &str) -> String {
    keys::control_key(drone_tag, control_type)
}

fn normalize_type(control_type: &str) -> String {
    match control_type.trim().to_ascii_lowercase().as_str() {
        "gimbal" | "camera" => CONTROL_GIMBAL.into(),
        _ => CONTROL_FLIGHT.into(),
    }
}

fn lease_secs(seconds: i32, default_secs: u32) -> i64 {
    let secs = if seconds <= 0 {
        default_secs as i64
    } else {
        seconds as i64
    };
    secs.clamp(5, 3_600)
}

fn broadcast(state: &DroneState, lease: &LeaseRecord, action: &str) {
    let _ = state.event_tx.send(DroneEvent::Control {
        drone_tag: lease.drone_tag.clone(),
        control_type: lease.control_type.clone(),
        holder: lease.holder.clone(),
        priority: lease.priority,
        expire_at_ms: lease.expire_at_ms,
        action: action.to_string(),
    });
}

/// 构造一条控制权审计记录。
fn audit_record(lease: &LeaseRecord, action: &str, result: &str, detail: &str) -> AuditRecord {
    AuditRecord {
        ts_ms: now_ms(),
        drone_tag: lease.drone_tag.clone(),
        category: "control".into(),
        action: action.to_string(),
        operator: lease.holder.clone(),
        result: result.to_string(),
        detail: detail.to_string(),
        control_type: lease.control_type.clone(),
        cmd_id: String::new(),
        params: String::new(),
        priority: lease.priority,
        finished_at_ms: 0,
    }
}

/// 本地缓存写入租约；Redis 为权威源时缓存只用于查询与过期广播。
fn cache_lease(state: &DroneState, lease: LeaseRecord) {
    state
        .leases
        .insert(key(&lease.drone_tag, &lease.control_type), lease);
}

fn cached_lease(state: &DroneState, drone_tag: &str, control_type: &str) -> Option<LeaseRecord> {
    state
        .leases
        .get(&key(drone_tag, control_type))
        .map(|l| l.clone())
}

/// 清理已过期的本地缓存并广播 `expired`（Redis 侧靠 TTL 自动消失）。
async fn clean_expired(state: &DroneState, drone_tag: &str, control_type: &str) {
    let k = key(drone_tag, control_type);
    let expired = state
        .leases
        .get(&k)
        .map(|l| l.expire_at_ms <= now_ms())
        .unwrap_or(false);
    if expired {
        if let Some((_, lease)) = state.leases.remove(&k) {
            state
                .write_audit(audit_record(&lease, "expire", "expired", "lease timeout"))
                .await;
            broadcast(state, &lease, "expired");
            state.persist();
        }
    }
}

/// 查询当前控制权。
pub async fn get(state: &DroneState, drone_tag: &str, control_type: &str) -> Option<LeaseRecord> {
    let control_type = normalize_type(control_type);
    clean_expired(state, drone_tag, &control_type).await;

    if let Some(redis) = state.redis.clone() {
        let k = key(drone_tag, &control_type);
        match state.scripts.read(&redis, &k).await {
            Ok(Some(lease)) => {
                let record = LeaseRecord {
                    drone_tag: drone_tag.to_string(),
                    control_type: control_type.clone(),
                    holder: lease.holder,
                    priority: lease.priority,
                    expire_at_ms: lease.expire_at_ms,
                    allow_takeover: lease.allow_takeover,
                };
                cache_lease(state, record.clone());
                return Some(record);
            }
            Ok(None) => {
                state.leases.remove(&k);
                return None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "[Control] redis read failed, using local cache");
            }
        }
    }

    cached_lease(state, drone_tag, &control_type)
}

/// 待应答的交接请求。
#[derive(Debug, Clone)]
pub struct PendingTakeover {
    pub requester: String,
    pub requested_at_ms: i64,
    pub expires_at_ms: i64,
    pub allow_takeover: bool,
}

/// 读取当前待应答的交接请求；无或已过期时返回 None。
pub async fn get_pending(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
) -> Option<PendingTakeover> {
    let control_type = normalize_type(control_type);
    let k = key(drone_tag, &control_type);
    let now = now_ms();
    if let Some(redis) = state.redis.clone() {
        if let Ok(Some(lease)) = state.scripts.read(&redis, &k).await {
            if lease.pending_requester.is_empty() || lease.pending_expires_at_ms <= now {
                return None;
            }
            return Some(PendingTakeover {
                requester: lease.pending_requester,
                requested_at_ms: 0,
                expires_at_ms: lease.pending_expires_at_ms,
                allow_takeover: lease.pending_allow_takeover,
            });
        }
    }
    state.pending.get(&k).and_then(|p| {
        if p.expires_at_ms > now {
            Some(PendingTakeover {
                requester: p.requester.clone(),
                requested_at_ms: 0,
                expires_at_ms: p.expires_at_ms,
                allow_takeover: p.allow_takeover,
            })
        } else {
            None
        }
    })
}

/// 设备层是否仍被本平台独占。
///
/// 与平台层租约**无关**：这是链路层的事实，由外部 GCS 检测驱动。
/// 检测到外部 GCS（或该设备从未上线）时为 false。
pub fn device_exclusive(state: &DroneState, drone_tag: &str) -> bool {
    state
        .devices
        .get(drone_tag)
        .map(|d| d.device_exclusive)
        .unwrap_or(false)
}

///
/// 无人持有或已过期时授予；持有者允许自动接管时直接授予并转移；
/// 持有者禁止接管时拒绝并创建交接请求，转入协商。
pub async fn acquire(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    priority: i32,
    lease_seconds: i32,
    allow_takeover: bool,
) -> Result<LeaseOutcome, String> {
    if drone_tag.trim().is_empty() {
        return Err("drone_tag is required".into());
    }
    if operator.trim().is_empty() {
        return Err("operator is required".into());
    }
    let control_type = normalize_type(control_type);
    clean_expired(state, drone_tag, &control_type).await;

    let k = key(drone_tag, &control_type);
    let now = now_ms();
    let lease_ms = lease_secs(lease_seconds, state.config.default_lease_sec) * 1000;
    let pending_ttl_ms = (state.config.takeover_timeout_sec.clamp(3, 60) as i64) * 1000;

    if let Some(redis) = state.redis.clone() {
        match state
            .scripts
            .acquire(
                &redis,
                &k,
                operator,
                priority,
                now,
                lease_ms,
                allow_takeover,
                pending_ttl_ms,
            )
            .await
        {
            Ok(result) => {
                if result.granted {
                    let transferred = !result.other.is_empty();
                    let lease = LeaseRecord {
                        drone_tag: drone_tag.to_string(),
                        control_type: control_type.clone(),
                        holder: operator.to_string(),
                        priority,
                        expire_at_ms: now + lease_ms,
                        allow_takeover,
                    };
                    cache_lease(state, lease.clone());
                    state
                        .write_audit(audit_record(
                            &lease,
                            "acquire",
                            "granted",
                            if transferred { "transferred" } else { "" },
                        ))
                        .await;
                    state.metrics_inc_labeled(
                        names::CONTROL_ACQUIRE_TOTAL,
                        &[("result", "granted")],
                    );
                    broadcast(state, &lease, "acquired");
                    state.persist();
                    return Ok(LeaseOutcome {
                        lease,
                        granted: true,
                        reason: "acquired".into(),
                        preempted: result.other,
                        pending: false,
                    });
                }
                if result.pending {
                    state.metrics_inc_labeled(
                        names::CONTROL_ACQUIRE_TOTAL,
                        &[("result", "pending")],
                    );
                    let lease = read_lease_cache(state, &k, result.other.clone(), priority, now);
                    return Ok(LeaseOutcome {
                        lease,
                        granted: false,
                        reason: format!(
                            "控制权由 `{}` 持有且禁止自动接管，已转交协商",
                            result.other
                        ),
                        preempted: String::new(),
                        pending: true,
                    });
                }
                state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "denied")]);
                let lease = read_lease_cache(state, &k, result.other.clone(), priority, now);
                return Ok(LeaseOutcome {
                    lease,
                    granted: false,
                    reason: format!("控制权由 `{}` 持有", result.other),
                    preempted: String::new(),
                    pending: false,
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "[Control] redis acquire failed, degrading to local lock");
            }
        }
    }

    acquire_local(
        state,
        drone_tag,
        &control_type,
        operator,
        priority,
        lease_ms,
        allow_takeover,
        pending_ttl_ms,
    )
    .await
}

/// 进程内降级仲裁：单实例互斥（Redis 不可用时）。
async fn acquire_local(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    priority: i32,
    lease_ms: i64,
    allow_takeover: bool,
    pending_ttl_ms: i64,
) -> Result<LeaseOutcome, String> {
    // 临界区：读-判断-写一次完成，避免并发申请同时成功。
    let (outcome, audit) = {
        let _guard = state.lease_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();
        let k = key(drone_tag, control_type);

        if let Some(existing) = cached_lease(state, drone_tag, control_type) {
            if existing.expire_at_ms > now {
                if existing.allow_takeover {
                    // 允许自动接管：直接授予并转移
                    let mut lease = existing.clone();
                    lease.holder = operator.to_string();
                    lease.priority = priority;
                    lease.expire_at_ms = now + lease_ms;
                    lease.allow_takeover = allow_takeover;
                    cache_lease(state, lease.clone());
                    state.pending.remove(&k);
                    let audit = audit_record(&lease, "acquire", "granted", "transferred");
                    state.push_audit(audit.clone());
                    state.metrics_inc_labeled(
                        names::CONTROL_ACQUIRE_TOTAL,
                        &[("result", "granted")],
                    );
                    broadcast(state, &lease, "acquired");
                    state.persist();
                    return Ok(LeaseOutcome {
                        lease,
                        granted: true,
                        reason: "acquired".into(),
                        preempted: existing.holder,
                        pending: false,
                    });
                }
                // 禁止自动接管：拒绝并转交协商
                let has_live_pending = state
                    .pending
                    .get(&k)
                    .map(|p| p.expires_at_ms > now)
                    .unwrap_or(false);
                if has_live_pending {
                    state
                        .metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "denied")]);
                    return Ok(LeaseOutcome {
                        lease: existing.clone(),
                        granted: false,
                        reason: format!("控制权由 `{}` 持有且禁止自动接管", existing.holder),
                        preempted: String::new(),
                        pending: false,
                    });
                }
                state.pending.insert(
                    k.clone(),
                    crate::state::PendingTakeover {
                        requester: operator.to_string(),
                        priority,
                        expires_at_ms: now + pending_ttl_ms,
                        allow_takeover,
                    },
                );
                state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "pending")]);
                return Ok(LeaseOutcome {
                    lease: existing.clone(),
                    granted: false,
                    reason: format!(
                        "控制权由 `{}` 持有且禁止自动接管，已转交协商",
                        existing.holder
                    ),
                    preempted: String::new(),
                    pending: true,
                });
            }
        }

        let lease = LeaseRecord {
            drone_tag: drone_tag.to_string(),
            control_type: control_type.to_string(),
            holder: operator.to_string(),
            priority,
            expire_at_ms: now + lease_ms,
            allow_takeover,
        };
        cache_lease(state, lease.clone());
        state.pending.remove(&k);
        let audit = audit_record(&lease, "acquire", "granted", "");
        state.push_audit(audit.clone());
        state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "granted")]);
        broadcast(state, &lease, "acquired");
        state.persist();
        (
            LeaseOutcome {
                lease,
                granted: true,
                reason: "acquired".into(),
                preempted: String::new(),
                pending: false,
            },
            audit,
        )
    };
    // 落库在临界区之外（MutexGuard 不能跨 await）。
    state.flush_audit_pg(&audit).await;
    Ok(outcome)
}

/// 抢占控制权：只有优先级**严格更高**才成功（规则 §6.7 / §17.2）。
pub async fn preempt(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    priority: i32,
    lease_seconds: i32,
) -> Result<LeaseOutcome, String> {
    if drone_tag.trim().is_empty() {
        return Err("drone_tag is required".into());
    }
    if operator.trim().is_empty() {
        return Err("operator is required".into());
    }
    let control_type = normalize_type(control_type);
    clean_expired(state, drone_tag, &control_type).await;

    let k = key(drone_tag, &control_type);
    let now = now_ms();
    let lease_ms = lease_secs(lease_seconds, state.config.default_lease_sec) * 1000;

    if let Some(redis) = state.redis.clone() {
        match state
            .scripts
            .preempt(&redis, &k, operator, priority, now, lease_ms, true)
            .await
        {
            Ok(result) => {
                if result.granted {
                    let lease = LeaseRecord {
                        drone_tag: drone_tag.to_string(),
                        control_type: control_type.clone(),
                        holder: operator.to_string(),
                        priority,
                        expire_at_ms: now + lease_ms,
                        allow_takeover: true,
                    };
                    cache_lease(state, lease.clone());
                    state.pending.remove(&k);
                    state
                        .write_audit(audit_record(
                            &lease,
                            "preempt",
                            "granted",
                            "higher priority",
                        ))
                        .await;
                    state.metrics_inc_labeled(
                        names::CONTROL_ACQUIRE_TOTAL,
                        &[("result", "preempted")],
                    );
                    state.metrics_inc(names::CONTROL_PREEMPT_TOTAL);
                    broadcast(state, &lease, "preempted");
                    state.persist();
                    return Ok(LeaseOutcome {
                        lease,
                        granted: true,
                        reason: "preempted".into(),
                        preempted: result.other,
                        pending: false,
                    });
                }
                state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "denied")]);
                let lease = read_lease_cache(state, &k, result.other.clone(), priority, now);
                return Ok(LeaseOutcome {
                    lease,
                    granted: false,
                    reason: format!("优先级不足：控制权由 `{}` 持有", result.other),
                    preempted: String::new(),
                    pending: false,
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "[Control] redis preempt failed, degrading to local lock");
            }
        }
    }

    preempt_local(
        state,
        drone_tag,
        &control_type,
        operator,
        priority,
        lease_ms,
    )
    .await
}

async fn preempt_local(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    priority: i32,
    lease_ms: i64,
) -> Result<LeaseOutcome, String> {
    let (outcome, audit) = {
        let _guard = state.lease_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_ms();

        if let Some(existing) = cached_lease(state, drone_tag, control_type) {
            if existing.expire_at_ms > now && priority <= existing.priority {
                state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "denied")]);
                return Ok(LeaseOutcome {
                    lease: existing.clone(),
                    granted: false,
                    reason: format!("优先级不足：控制权由 `{}` 持有", existing.holder),
                    preempted: String::new(),
                    pending: false,
                });
            }
            let mut lease = existing.clone();
            lease.holder = operator.to_string();
            lease.priority = priority;
            lease.expire_at_ms = now + lease_ms;
            cache_lease(state, lease.clone());
            // 抢占后清除残留交接请求，避免下次释放把控制权错误地交给已被抢占者
            state.pending.remove(&key(drone_tag, control_type));
            let audit = audit_record(&lease, "preempt", "granted", "higher priority");
            state.push_audit(audit.clone());
            state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "preempted")]);
            state.metrics_inc(names::CONTROL_PREEMPT_TOTAL);
            broadcast(state, &lease, "preempted");
            state.persist();
            let preempted = existing.holder.clone();
            (
                LeaseOutcome {
                    lease,
                    granted: true,
                    reason: "preempted".into(),
                    preempted,
                    pending: false,
                },
                audit,
            )
        } else {
            let lease = LeaseRecord {
                drone_tag: drone_tag.to_string(),
                control_type: control_type.to_string(),
                holder: operator.to_string(),
                priority,
                expire_at_ms: now + lease_ms,
                allow_takeover: true,
            };
            cache_lease(state, lease.clone());
            state.pending.remove(&key(drone_tag, control_type));
            let audit = audit_record(&lease, "acquire", "granted", "");
            state.push_audit(audit.clone());
            state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "granted")]);
            broadcast(state, &lease, "acquired");
            state.persist();
            (
                LeaseOutcome {
                    lease,
                    granted: true,
                    reason: "acquired".into(),
                    preempted: String::new(),
                    pending: false,
                },
                audit,
            )
        }
    };
    // 落库在临界区之外（MutexGuard 不能跨 await）。
    state.flush_audit_pg(&audit).await;
    Ok(outcome)
}

/// 释放控制权；`force` 为真时不受持有人限制（管理员强制释放）。
pub async fn release(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    force: bool,
) -> Result<LeaseRecord, String> {
    let control_type = normalize_type(control_type);
    let k = key(drone_tag, &control_type);

    let existing = match get(state, drone_tag, &control_type).await {
        Some(lease) => lease,
        None => {
            return Ok(LeaseRecord {
                drone_tag: drone_tag.to_string(),
                control_type,
                holder: String::new(),
                priority: 0,
                expire_at_ms: 0,
                allow_takeover: true,
            })
        }
    };

    if !force && existing.holder != operator {
        return Err(format!(
            "控制权由 `{}` 持有，不能由 `{operator}` 释放",
            existing.holder
        ));
    }

    let now = now_ms();
    let lease_ms = state.config.default_lease_sec as i64 * 1000;

    if let Some(redis) = state.redis.clone() {
        match state
            .scripts
            .release(&redis, &k, operator, now, lease_ms, force)
            .await
        {
            Ok(result) if result.released => {
                state.pending.remove(&k);
                if !result.inherited_by.is_empty() {
                    let lease = state
                        .scripts
                        .read(&redis, &k)
                        .await
                        .ok()
                        .flatten()
                        .map(|l| LeaseRecord {
                            drone_tag: drone_tag.to_string(),
                            control_type: control_type.clone(),
                            holder: l.holder,
                            priority: l.priority,
                            expire_at_ms: l.expire_at_ms,
                            allow_takeover: l.allow_takeover,
                        })
                        .unwrap_or(LeaseRecord {
                            drone_tag: drone_tag.to_string(),
                            control_type: control_type.clone(),
                            holder: result.inherited_by.clone(),
                            priority: 0,
                            expire_at_ms: now + lease_ms,
                            allow_takeover: true,
                        });
                    cache_lease(state, lease.clone());
                    state
                        .write_audit(audit_record(
                            &lease,
                            "takeover",
                            "inherited",
                            "control passed to pending requester",
                        ))
                        .await;
                    broadcast(state, &lease, "inherited");
                    state.persist();
                    return Ok(lease);
                }
                state.leases.remove(&k);
                state
                    .write_audit(audit_record(
                        &existing,
                        if force { "force_release" } else { "release" },
                        "released",
                        if force { "force" } else { "" },
                    ))
                    .await;
                broadcast(state, &existing, "released");
                state.persist();
                return Ok(existing);
            }
            Ok(_) => {
                return Err(format!(
                    "控制权由 `{}` 持有，不能由 `{operator}` 释放",
                    existing.holder
                ))
            }
            Err(e) => {
                tracing::warn!(error = %e, "[Control] redis release failed, degrading to local lock");
            }
        }
    }

    // 本地降级路径：进程内交接协商。
    let (outcome, audit) = {
        let _guard = state.lease_lock.lock().unwrap_or_else(|e| e.into_inner());
        let still_held = cached_lease(state, drone_tag, &control_type)
            .map(|l| l.holder == operator)
            .unwrap_or(false);
        if !force && !still_held {
            return Err(format!(
                "控制权由 `{}` 持有，不能由 `{operator}` 释放",
                existing.holder
            ));
        }
        let pending = state
            .pending
            .remove(&k)
            .map(|(_, p)| p)
            .filter(|p| p.expires_at_ms > now);
        if let Some(p) = pending {
            let lease = LeaseRecord {
                drone_tag: drone_tag.to_string(),
                control_type: control_type.clone(),
                holder: p.requester.clone(),
                priority: p.priority,
                expire_at_ms: now + lease_ms,
                allow_takeover: p.allow_takeover,
            };
            cache_lease(state, lease.clone());
            let audit = audit_record(
                &lease,
                "takeover",
                "inherited",
                "control passed to pending requester",
            );
            state.push_audit(audit.clone());
            broadcast(state, &lease, "inherited");
            state.persist();
            (lease, audit)
        } else {
            state.leases.remove(&k);
            let audit = audit_record(
                &existing,
                if force { "force_release" } else { "release" },
                "released",
                if force { "force" } else { "" },
            );
            state.push_audit(audit.clone());
            broadcast(state, &existing, "released");
            state.persist();
            (existing.clone(), audit)
        }
    };
    state.flush_audit_pg(&audit).await;
    Ok(outcome)
}

/// 持有者应答交接请求：`yield` 让出控制权，`reject` 维持原状。
///
/// 仅当前持有人可应答；无待应答请求或请求已过期时返回未授予。
pub async fn respond_takeover(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    decision: &str,
) -> Result<LeaseOutcome, String> {
    if drone_tag.trim().is_empty() {
        return Err("drone_tag is required".into());
    }
    if operator.trim().is_empty() {
        return Err("operator is required".into());
    }
    if decision != "yield" && decision != "reject" {
        return Err("decision must be yield or reject".into());
    }
    let control_type = normalize_type(control_type);
    let k = key(drone_tag, &control_type);
    let now = now_ms();
    let lease_ms = state.config.default_lease_sec as i64 * 1000;

    if let Some(redis) = state.redis.clone() {
        match state
            .scripts
            .respond_takeover(&redis, &k, operator, decision, now, lease_ms, 0)
            .await
        {
            Ok(result) if result.released => {
                let lease = state
                    .scripts
                    .read(&redis, &k)
                    .await
                    .ok()
                    .flatten()
                    .map(|l| LeaseRecord {
                        drone_tag: drone_tag.to_string(),
                        control_type: control_type.clone(),
                        holder: l.holder,
                        priority: l.priority,
                        expire_at_ms: l.expire_at_ms,
                        allow_takeover: l.allow_takeover,
                    })
                    .unwrap_or(LeaseRecord {
                        drone_tag: drone_tag.to_string(),
                        control_type: control_type.clone(),
                        holder: result.inherited_by.clone(),
                        priority: 0,
                        expire_at_ms: now + lease_ms,
                        allow_takeover: true,
                    });
                cache_lease(state, lease.clone());
                state.pending.remove(&k);
                state
                    .write_audit(audit_record(
                        &lease,
                        "takeover",
                        "yielded",
                        "handover granted",
                    ))
                    .await;
                broadcast(state, &lease, "yielded");
                state.persist();
                return Ok(LeaseOutcome {
                    lease,
                    granted: true,
                    reason: "yielded".into(),
                    preempted: String::new(),
                    pending: false,
                });
            }
            Ok(result) => {
                let lease = read_lease_cache(state, &k, String::new(), 0, now);
                let _ = &result;
                state
                    .write_audit(audit_record(
                        &lease,
                        "takeover",
                        "rejected",
                        "handover rejected",
                    ))
                    .await;
                return Ok(LeaseOutcome {
                    lease,
                    granted: false,
                    reason: "rejected".into(),
                    preempted: String::new(),
                    pending: false,
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "[Control] redis respond failed, degrading to local lock");
            }
        }
    }

    // 本地降级路径。
    let (outcome, audit) = {
        let _guard = state.lease_lock.lock().unwrap_or_else(|e| e.into_inner());
        let existing =
            cached_lease(state, drone_tag, &control_type).filter(|l| l.expire_at_ms > now);
        let Some(existing) = existing else {
            return Ok(LeaseOutcome {
                lease: read_lease_cache(state, &k, String::new(), 0, now),
                granted: false,
                reason: "no pending takeover".into(),
                preempted: String::new(),
                pending: false,
            });
        };
        if existing.holder != operator {
            return Ok(LeaseOutcome {
                lease: existing,
                granted: false,
                reason: "only the holder may respond".into(),
                preempted: String::new(),
                pending: false,
            });
        }
        let pending = state
            .pending
            .remove(&k)
            .map(|(_, p)| p)
            .filter(|p| p.expires_at_ms > now);
        match pending {
            Some(p) if decision == "yield" => {
                let lease = LeaseRecord {
                    drone_tag: drone_tag.to_string(),
                    control_type: control_type.clone(),
                    holder: p.requester.clone(),
                    priority: p.priority,
                    expire_at_ms: now + lease_ms,
                    allow_takeover: p.allow_takeover,
                };
                cache_lease(state, lease.clone());
                let audit = audit_record(&lease, "takeover", "yielded", "handover granted");
                state.push_audit(audit.clone());
                broadcast(state, &lease, "yielded");
                state.persist();
                (
                    LeaseOutcome {
                        lease,
                        granted: true,
                        reason: "yielded".into(),
                        preempted: String::new(),
                        pending: false,
                    },
                    audit,
                )
            }
            _ => {
                let audit = audit_record(&existing, "takeover", "rejected", "handover rejected");
                state.push_audit(audit.clone());
                (
                    LeaseOutcome {
                        lease: existing,
                        granted: false,
                        reason: "rejected".into(),
                        preempted: String::new(),
                        pending: false,
                    },
                    audit,
                )
            }
        }
    };
    state.flush_audit_pg(&audit).await;
    Ok(outcome)
}

/// 续约：只允许当前持有人（规则 §6.7）。
pub async fn renew(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
    lease_seconds: i32,
) -> Result<LeaseOutcome, String> {
    let control_type = normalize_type(control_type);
    let k = key(drone_tag, &control_type);
    let now = now_ms();
    let lease_ms = lease_secs(lease_seconds, state.config.default_lease_sec) * 1000;

    if let Some(redis) = state.redis.clone() {
        match state
            .scripts
            .renew(&redis, &k, operator, now, lease_ms)
            .await
        {
            Ok(true) => {
                let lease = LeaseRecord {
                    drone_tag: drone_tag.to_string(),
                    control_type: control_type.clone(),
                    holder: operator.to_string(),
                    priority: cached_lease(state, drone_tag, &control_type)
                        .map(|l| l.priority)
                        .unwrap_or(0),
                    expire_at_ms: now + lease_ms,
                    allow_takeover: cached_lease(state, drone_tag, &control_type)
                        .map(|l| l.allow_takeover)
                        .unwrap_or(true),
                };
                cache_lease(state, lease.clone());
                state
                    .write_audit(audit_record(&lease, "renew", "granted", "same holder"))
                    .await;
                state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "renewed")]);
                state.persist();
                broadcast(state, &lease, "renewed");
                return Ok(LeaseOutcome {
                    lease,
                    granted: true,
                    reason: "renewed".into(),
                    preempted: String::new(),
                    pending: false,
                });
            }
            Ok(false) => {
                let holder = cached_lease(state, drone_tag, &control_type)
                    .map(|l| l.holder)
                    .unwrap_or_default();
                return Err(format!(
                    "控制权由 `{holder}` 持有，不能由 `{operator}` 续约"
                ));
            }
            Err(e) => {
                tracing::warn!(error = %e, "[Control] redis renew failed, degrading to local lock");
            }
        }
    }

    let (outcome, audit) = {
        let _guard = state.lease_lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(existing) = cached_lease(state, drone_tag, &control_type) else {
            return Err("控制权不存在".into());
        };
        if existing.holder != operator {
            return Err(format!(
                "控制权由 `{}` 持有，不能由 `{operator}` 续约",
                existing.holder
            ));
        }
        let mut lease = existing.clone();
        lease.expire_at_ms = now + lease_ms;
        cache_lease(state, lease.clone());
        let audit = audit_record(&lease, "renew", "granted", "same holder");
        state.push_audit(audit.clone());
        state.metrics_inc_labeled(names::CONTROL_ACQUIRE_TOTAL, &[("result", "renewed")]);
        state.persist();
        (
            LeaseOutcome {
                lease,
                granted: true,
                reason: "renewed".into(),
                preempted: String::new(),
                pending: false,
            },
            audit,
        )
    };
    // 落库在临界区之外（MutexGuard 不能跨 await）。
    broadcast(state, &outcome.lease, "renewed");
    state.flush_audit_pg(&audit).await;
    Ok(outcome)
}

/// 飞行/云台指令下发前的控制权校验。
pub async fn ensure_holder(
    state: &DroneState,
    drone_tag: &str,
    control_type: &str,
    operator: &str,
) -> Result<(), String> {
    if !state.config.require_control {
        return Ok(());
    }
    let control_type = normalize_type(control_type);
    let Some(lease) = get(state, drone_tag, &control_type).await else {
        return Err("未持有飞行控制权，请先申请控制权".into());
    };
    if lease.holder != operator {
        return Err(format!("控制权由 `{}` 持有", lease.holder));
    }
    Ok(())
}

/// 后台清理过期租约（本地缓存）。
pub async fn reap_expired(state: &DroneState) -> usize {
    let now = now_ms();
    let expired: Vec<String> = state
        .leases
        .iter()
        .filter(|e| e.value().expire_at_ms <= now)
        .map(|e| e.key().clone())
        .collect();

    let mut count = 0;
    for k in expired {
        if let Some((_, lease)) = state.leases.remove(&k) {
            state
                .write_audit(audit_record(&lease, "expire", "expired", "lease timeout"))
                .await;
            broadcast(state, &lease, "expired");
            count += 1;
        }
    }
    if count > 0 {
        state.persist();
    }
    count
}

/// 构造一条只用于展示的租约（Redis 拒绝时用对方持有人填充）。
fn read_lease_cache(
    state: &DroneState,
    k: &str,
    holder: String,
    priority: i32,
    now: i64,
) -> LeaseRecord {
    if let Some(cached) = state.leases.get(k) {
        return cached.clone();
    }
    LeaseRecord {
        drone_tag: k.split(':').nth(1).unwrap_or_default().to_string(),
        control_type: k.split(':').nth(2).unwrap_or_default().to_string(),
        holder,
        priority,
        expire_at_ms: now,
        allow_takeover: true,
    }
}

/// 预热 Redis 脚本（启动时调用；失败不阻断启动）。
pub async fn preload_scripts(state: &DroneState) {
    if let Some(redis) = state.redis.clone() {
        let scripts: Arc<LeaseScripts> = state.scripts.clone();
        if let Err(e) = scripts.preload(&redis).await {
            tracing::warn!(error = %e, "[Control] lua scripts preload failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DroneConfig;

    fn state() -> DroneState {
        DroneState::new(DroneConfig {
            require_control: true,
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn first_acquire_wins_and_second_is_denied() {
        let s = state();
        let a = acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        assert!(a.granted);
        let b = acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        assert!(!b.granted);
        assert_eq!(b.lease.holder, "alice");
        assert_eq!(s.recent_audits("d1", 10).len(), 1);
    }

    #[tokio::test]
    async fn only_holder_can_release_unless_forced() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, true)
            .await
            .unwrap();
        assert!(release(&s, "d1", "flight", "bob", false).await.is_err());
        assert!(release(&s, "d1", "flight", "alice", false).await.is_ok());
        assert!(get(&s, "d1", "flight").await.is_none());
    }

    #[tokio::test]
    async fn ensure_holder_blocks_other_operator() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, true)
            .await
            .unwrap();
        assert!(ensure_holder(&s, "d1", "flight", "alice").await.is_ok());
        assert!(ensure_holder(&s, "d1", "flight", "bob").await.is_err());
    }

    #[tokio::test]
    async fn expired_lease_is_reaped() {
        let s = state();
        let mut lease = LeaseRecord {
            drone_tag: "d1".into(),
            control_type: "flight".into(),
            holder: "alice".into(),
            priority: 1,
            expire_at_ms: now_ms() - 1,
            allow_takeover: true,
        };
        s.leases.insert(key("d1", "flight"), lease.clone());
        assert_eq!(reap_expired(&s).await, 1);
        assert!(get(&s, "d1", "flight").await.is_none());

        lease.expire_at_ms = now_ms() + 10_000;
        s.leases.insert(key("d1", "flight"), lease);
        assert_eq!(reap_expired(&s).await, 0);
    }

    #[tokio::test]
    async fn require_control_false_allows_commands() {
        let s = DroneState::new(DroneConfig {
            require_control: false,
            ..Default::default()
        });
        assert!(ensure_holder(&s, "d1", "flight", "anyone").await.is_ok());
    }

    // ---------- 规则 §6.7 / §17.2：acquire 不按优先级抢占，preempt 才抢 ----------

    #[tokio::test]
    async fn acquire_never_preempts_higher_priority() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();

        let b = acquire(&s, "d1", "flight", "bob", 20, 30, true)
            .await
            .unwrap();

        assert!(!b.granted, "acquire 不得按优先级抢占");
        assert_eq!(
            get(&s, "d1", "flight").await.unwrap().holder,
            "alice",
            "控制权仍归原持有人"
        );
    }

    #[tokio::test]
    async fn preempt_requires_strictly_higher_priority() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();

        let same = preempt(&s, "d1", "flight", "bob", 10, 30).await.unwrap();
        assert!(!same.granted, "同优先级不得抢占");

        let lower = preempt(&s, "d1", "flight", "bob", 5, 30).await.unwrap();
        assert!(!lower.granted, "低优先级不得抢占");

        let higher = preempt(&s, "d1", "flight", "bob", 20, 30).await.unwrap();
        assert!(higher.granted, "更高优先级应抢占成功");
        assert_eq!(higher.preempted, "alice", "必须返回被抢占者");
        assert_eq!(get(&s, "d1", "flight").await.unwrap().holder, "bob");
    }

    #[tokio::test]
    async fn renew_only_by_holder() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, true)
            .await
            .unwrap();

        assert!(
            renew(&s, "d1", "flight", "bob", 30).await.is_err(),
            "非持有人不得续约"
        );
        assert!(renew(&s, "d1", "flight", "alice", 30).await.is_ok());
    }

    #[tokio::test]
    async fn concurrent_acquire_has_exactly_one_winner() {
        let s = std::sync::Arc::new(state());
        let mut handles = Vec::new();
        for i in 0..8 {
            let s = s.clone();
            handles.push(tokio::spawn(async move {
                acquire(&s, "d1", "flight", &format!("op-{i}"), 10, 30, false).await
            }));
        }

        let mut granted = 0;
        for h in handles {
            let outcome = h.await.unwrap().unwrap();
            if outcome.granted {
                granted += 1;
            }
        }

        assert_eq!(granted, 1, "并发申请控制权只能有一个赢家");
    }

    #[tokio::test]
    async fn lease_key_follows_rule_namespace() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, true)
            .await
            .unwrap();
        assert!(
            s.leases.contains_key("control:d1:flight"),
            "控制权键必须为 control:drone_tag:control_type"
        );
    }

    // ---------- 接管位与交接协商 ----------

    #[tokio::test]
    async fn allow_takeover_true_transfers_on_second_acquire() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, true)
            .await
            .unwrap();
        let b = acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        assert!(b.granted, "允许接管时应直接转移");
        assert_eq!(b.lease.holder, "bob");
        assert_eq!(b.preempted, "alice");
    }

    #[tokio::test]
    async fn allow_takeover_false_rejects_and_creates_pending() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        let b = acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        assert!(!b.granted, "禁止接管时不得授予");
        assert_eq!(b.lease.holder, "alice");
        assert!(b.pending, "必须创建 pending");
    }

    #[tokio::test]
    async fn pending_is_not_duplicated() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        let c = acquire(&s, "d1", "flight", "carol", 10, 30, true)
            .await
            .unwrap();
        assert!(!c.granted);
        assert!(!c.pending, "同一控制权不得重复创建 pending");
    }

    #[tokio::test]
    async fn respond_yield_transfers_ownership() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        let r = respond_takeover(&s, "d1", "flight", "alice", "yield")
            .await
            .unwrap();
        assert!(r.granted, "让出应转移所有权");
        assert_eq!(get(&s, "d1", "flight").await.unwrap().holder, "bob");
    }

    #[tokio::test]
    async fn respond_reject_keeps_ownership() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        let r = respond_takeover(&s, "d1", "flight", "alice", "reject")
            .await
            .unwrap();
        assert!(!r.granted);
        assert_eq!(get(&s, "d1", "flight").await.unwrap().holder, "alice");
    }

    #[tokio::test]
    async fn only_holder_may_respond() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        let r = respond_takeover(&s, "d1", "flight", "bob", "yield")
            .await
            .unwrap();
        assert!(!r.granted, "非持有人不得应答");
        assert_eq!(get(&s, "d1", "flight").await.unwrap().holder, "alice");
    }

    #[tokio::test]
    async fn release_hands_control_to_pending_requester() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        acquire(&s, "d1", "flight", "bob", 10, 30, true)
            .await
            .unwrap();
        release(&s, "d1", "flight", "alice", false).await.unwrap();
        assert_eq!(
            get(&s, "d1", "flight").await.unwrap().holder,
            "bob",
            "释放时应把控制权交给 pending 请求人"
        );
    }

    #[tokio::test]
    async fn preempt_bypasses_takeover_bit() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        let p = preempt(&s, "d1", "flight", "bob", 20, 30).await.unwrap();
        assert!(p.granted, "优先级抢占路径不受接管位约束");
        assert_eq!(get(&s, "d1", "flight").await.unwrap().holder, "bob");
    }

    #[tokio::test]
    async fn lease_survives_snapshot_roundtrip() {
        let s = state();
        acquire(&s, "d1", "flight", "alice", 10, 30, false)
            .await
            .unwrap();
        let lease = s
            .leases
            .get(&keys::control_key("d1", "flight"))
            .map(|v| v.clone())
            .expect("租约已缓存");
        let json = serde_json::to_string(&lease).expect("serialize");
        let back: LeaseRecord = serde_json::from_str(&json).expect("deserialize");
        assert!(!back.allow_takeover, "接管位必须原样往返");
    }

    #[tokio::test]
    async fn legacy_snapshot_without_takeover_bit_defaults_to_allowed() {
        let legacy = r#"{"drone_tag":"d1","control_type":"flight","holder":"alice","priority":10,"expire_at_ms":1}"#;
        let back: LeaseRecord = serde_json::from_str(legacy).expect("deserialize");
        assert!(back.allow_takeover, "旧快照缺字段时必须按「允许接管」处理");
    }
}
