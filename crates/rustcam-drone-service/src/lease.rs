//! 控制权租约的 Redis Lua 仲裁（规则 §6.7）。
//!
//! 仲裁必须「读-判断-写一次完成」，因此全部走 Lua 脚本：
//! 运行时用 `EVALSHA`；Redis 重启导致 SHA 失效（`NOSCRIPT`）时，
//! 由 `redis::Script` 自动重新 `SCRIPT LOAD` 并重试一次。
//!
//! 脚本内不取服务器时间：时间戳一律由 Rust 传入，避免多机时钟偏差。

use redis::Script;

use crate::infra::redis::DroneRedis;

pub const ACQUIRE_LUA: &str = include_str!("lua/acquire.lua");
pub const RELEASE_LUA: &str = include_str!("lua/release.lua");
pub const RENEW_LUA: &str = include_str!("lua/renew.lua");
pub const PREEMPT_LUA: &str = include_str!("lua/preempt.lua");
pub const RESPOND_TAKEOVER_LUA: &str = include_str!("lua/respond_takeover.lua");

/// 控制权仲裁结果：`granted` 是否成功，`other` 为对方持有人（失败或被顶替者），
/// `pending` 表示是否创建了交接请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arbitration {
    pub granted: bool,
    pub other: String,
    pub pending: bool,
}

/// 释放/移交的结果：`released` 是否发生移交，`inherited_by` 是继承控制权的人。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeoverOutcome {
    pub released: bool,
    pub inherited_by: String,
}

/// 五个控制权脚本。
#[derive(Clone)]
pub struct LeaseScripts {
    pub acquire: Script,
    pub release: Script,
    pub renew: Script,
    pub preempt: Script,
    pub respond_takeover: Script,
}

impl Default for LeaseScripts {
    fn default() -> Self {
        Self::new()
    }
}

impl LeaseScripts {
    pub fn new() -> LeaseScripts {
        LeaseScripts {
            acquire: Script::new(ACQUIRE_LUA),
            release: Script::new(RELEASE_LUA),
            renew: Script::new(RENEW_LUA),
            preempt: Script::new(PREEMPT_LUA),
            respond_takeover: Script::new(RESPOND_TAKEOVER_LUA),
        }
    }

    /// 启动时预热：把脚本装进 Redis，避免首次调用出现 NOSCRIPT。
    pub async fn preload(&self, redis: &DroneRedis) -> anyhow::Result<()> {
        for source in [
            ACQUIRE_LUA,
            RELEASE_LUA,
            RENEW_LUA,
            PREEMPT_LUA,
            RESPOND_TAKEOVER_LUA,
        ] {
            redis.script_load(source).await?;
        }
        Ok(())
    }

    /// 申请控制权。
    ///
    /// 无人持有或已过期时授予；持有者允许自动接管时直接授予并转移；
    /// 否则拒绝并创建交接请求（`pending = true`）。
    pub async fn acquire(
        &self,
        redis: &DroneRedis,
        key: &str,
        holder: &str,
        priority: i32,
        now_ms: i64,
        lease_ms: i64,
        allow_takeover: bool,
        pending_ttl_ms: i64,
    ) -> anyhow::Result<Arbitration> {
        let mut conn = redis.connection();
        let (granted, other, pending): (i64, String, i64) = self
            .acquire
            .key(key)
            .arg(holder)
            .arg(priority)
            .arg(now_ms)
            .arg(lease_ms)
            .arg(if allow_takeover { 1 } else { 0 })
            .arg(pending_ttl_ms)
            .invoke_async(&mut conn)
            .await?;
        Ok(Arbitration {
            granted: granted == 1,
            other,
            pending: pending == 1,
        })
    }

    /// 抢占控制权：只有优先级严格更高才成功。
    ///
    /// 抢占无视持有者的接管位设置——它是安全应急通道，不是协商路径。
    pub async fn preempt(
        &self,
        redis: &DroneRedis,
        key: &str,
        holder: &str,
        priority: i32,
        now_ms: i64,
        lease_ms: i64,
        allow_takeover: bool,
    ) -> anyhow::Result<Arbitration> {
        let mut conn = redis.connection();
        let (granted, other): (i64, String) = self
            .preempt
            .key(key)
            .arg(holder)
            .arg(priority)
            .arg(now_ms)
            .arg(lease_ms)
            .arg(if allow_takeover { 1 } else { 0 })
            .invoke_async(&mut conn)
            .await?;
        Ok(Arbitration {
            granted: granted == 1,
            other,
            pending: false,
        })
    }

    /// 续约：只允许当前持有人。
    pub async fn renew(
        &self,
        redis: &DroneRedis,
        key: &str,
        holder: &str,
        now_ms: i64,
        lease_ms: i64,
    ) -> anyhow::Result<bool> {
        let mut conn = redis.connection();
        let renewed: i64 = self
            .renew
            .key(key)
            .arg(holder)
            .arg(now_ms)
            .arg(lease_ms)
            .invoke_async(&mut conn)
            .await?;
        Ok(renewed == 1)
    }

    /// 释放控制权；若存在未过期的交接请求，控制权移交给请求人。
    pub async fn release(
        &self,
        redis: &DroneRedis,
        key: &str,
        holder: &str,
        now_ms: i64,
        lease_ms: i64,
        force: bool,
    ) -> anyhow::Result<TakeoverOutcome> {
        let mut conn = redis.connection();
        if force {
            let _: i64 = redis::cmd("DEL").arg(key).query_async(&mut conn).await?;
            return Ok(TakeoverOutcome {
                released: true,
                inherited_by: String::new(),
            });
        }
        let (released, inherited): (i64, String) = self
            .release
            .key(key)
            .arg(holder)
            .arg(now_ms)
            .arg(lease_ms)
            .invoke_async(&mut conn)
            .await?;
        Ok(TakeoverOutcome {
            released: released == 1,
            inherited_by: inherited,
        })
    }

    /// 持有者应答交接请求：`yield` 让出控制权，`reject` 维持原状。
    pub async fn respond_takeover(
        &self,
        redis: &DroneRedis,
        key: &str,
        holder: &str,
        decision: &str,
        now_ms: i64,
        lease_ms: i64,
        priority: i32,
    ) -> anyhow::Result<TakeoverOutcome> {
        let mut conn = redis.connection();
        let (granted, other): (i64, String) = self
            .respond_takeover
            .key(key)
            .arg(holder)
            .arg(decision)
            .arg(now_ms)
            .arg(lease_ms)
            .arg(priority)
            .invoke_async(&mut conn)
            .await?;
        Ok(TakeoverOutcome {
            released: granted == 1,
            inherited_by: other,
        })
    }

    /// 读取当前租约字段。
    pub async fn read(&self, redis: &DroneRedis, key: &str) -> anyhow::Result<Option<RedisLease>> {
        let mut conn = redis.connection();
        let fields: Vec<(String, String)> = redis::cmd("HGETALL")
            .arg(key)
            .query_async(&mut conn)
            .await?;
        if fields.is_empty() {
            return Ok(None);
        }
        let map: std::collections::HashMap<String, String> = fields.into_iter().collect();
        Ok(Some(RedisLease {
            holder: map.get("holder").cloned().unwrap_or_default(),
            priority: map
                .get("priority")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0),
            expire_at_ms: map
                .get("expire_at")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0),
            // 存量键没有该字段时按允许接管处理
            allow_takeover: match map.get("allow_takeover").map(|s| s.as_str()) {
                Some("0") => false,
                Some(_) => true,
                None => true,
            },
            pending_requester: map.get("pending_requester").cloned().unwrap_or_default(),
            pending_expires_at_ms: map
                .get("pending_expires_at")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0),
            pending_allow_takeover: match map.get("pending_allow_takeover").map(|s| s.as_str()) {
                Some("0") => false,
                Some(_) => true,
                None => true,
            },
        }))
    }
}

/// Redis 中的租约字段。
#[derive(Debug, Clone)]
pub struct RedisLease {
    pub holder: String,
    pub priority: i32,
    pub expire_at_ms: i64,
    pub allow_takeover: bool,
    pub pending_requester: String,
    pub pending_expires_at_ms: i64,
    pub pending_allow_takeover: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_loaded_from_lua_files() {
        assert!(ACQUIRE_LUA.contains("HMGET"));
        assert!(ACQUIRE_LUA.contains("PEXPIRE"));
        assert!(RELEASE_LUA.contains("HMGET"));
        assert!(RENEW_LUA.contains("expire_at"));
        assert!(PREEMPT_LUA.contains("prio > old_prio"));
        assert!(RESPOND_TAKEOVER_LUA.contains("pending_requester"));
    }

    #[test]
    fn scripts_do_not_use_server_time() {
        for src in [
            ACQUIRE_LUA,
            RELEASE_LUA,
            RENEW_LUA,
            PREEMPT_LUA,
            RESPOND_TAKEOVER_LUA,
        ] {
            assert!(
                !src.contains("redis.call('TIME')") && !src.contains("redis.call(\"TIME\")"),
                "脚本内不得使用服务器时间"
            );
        }
    }
}
