-- KEYS[1] = control:{drone_tag}:{control_type}
-- ARGV[1] = holder, ARGV[2] = priority, ARGV[3] = now_ms, ARGV[4] = lease_ms
-- ARGV[5] = allow_takeover(0|1), ARGV[6] = pending_ttl_ms
-- 返回 {granted(0|1), 持有者, pending_created(0|1)}
local key    = KEYS[1]
local holder = ARGV[1]
local prio   = tonumber(ARGV[2])
local now    = tonumber(ARGV[3])
local lease  = tonumber(ARGV[4])
local allow  = tonumber(ARGV[5])
local pending_ttl = tonumber(ARGV[6])

local cur = redis.call('HMGET', key, 'holder', 'priority', 'expire_at', 'allow_takeover',
                       'pending_requester', 'pending_expires_at')
local cur_holder = cur[1]
local cur_expire = tonumber(cur[3] or '0')
local cur_allow  = tonumber(cur[4] or '1')
local pending_requester = cur[5]
local pending_expires = tonumber(cur[6] or '0')

-- 无人持有或已过期：直接授予
if not cur_holder or now >= cur_expire then
  redis.call('HSET', key,
    'holder', holder,
    'priority', prio,
    'acquired_at', now,
    'expire_at', now + lease,
    'allow_takeover', allow)
  redis.call('HDEL', key, 'pending_requester', 'pending_priority', 'pending_expires_at', 'pending_allow_takeover')
  redis.call('PEXPIRE', key, lease)
  return {1, '', 0}
end

-- 持有者允许自动接管：直接授予并转移，原持有者被顶替
if cur_allow == 1 then
  redis.call('HSET', key,
    'holder', holder,
    'priority', prio,
    'acquired_at', now,
    'expire_at', now + lease,
    'allow_takeover', allow)
  redis.call('HDEL', key, 'pending_requester', 'pending_priority', 'pending_expires_at', 'pending_allow_takeover')
  redis.call('PEXPIRE', key, lease)
  return {1, cur_holder, 0}
end

-- 持有者禁止自动接管：拒绝并转交协商
-- 已有未过期的 pending 时不覆盖，保留最早的请求
if pending_requester and pending_expires > now then
  return {0, cur_holder, 0}
end

redis.call('HSET', key,
  'pending_requester', holder,
  'pending_priority', prio,
  'pending_expires_at', now + pending_ttl,
  'pending_allow_takeover', allow)
-- pending 必须活得比租约久：TTL 取租约剩余与 pending 期限的较大值
local ttl = lease
local lease_remaining = cur_expire - now
if lease_remaining > ttl then
  ttl = lease_remaining
end
if pending_ttl > ttl then
  ttl = pending_ttl
end
redis.call('PEXPIRE', key, ttl)
return {0, cur_holder, 1}
