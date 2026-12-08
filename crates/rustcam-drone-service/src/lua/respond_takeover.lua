-- KEYS[1] = control:{drone_tag}:{control_type}
-- ARGV[1] = holder, ARGV[2] = decision(yield|reject), ARGV[3] = now_ms
-- ARGV[4] = lease_ms, ARGV[5] = requester_priority
-- 返回 {granted(0|1), 对方持有人或空串}
local key    = KEYS[1]
local holder = ARGV[1]
local decision = ARGV[2]
local now    = tonumber(ARGV[3])
local lease  = tonumber(ARGV[4])
local prio   = tonumber(ARGV[5])

local cur = redis.call('HMGET', key, 'holder', 'pending_requester', 'pending_expires_at',
                       'pending_allow_takeover', 'expire_at', 'pending_priority')
local cur_holder = cur[1]
local pending_requester = cur[2]
local pending_expires = tonumber(cur[3] or '0')
local pending_allow = tonumber(cur[4] or '1')
local expire_at = tonumber(cur[5] or '0')
local pending_priority = tonumber(cur[6] or ARGV[5])

-- 只有当前持有者可以应答
if cur_holder ~= holder then
  return {0, ''}
end

-- 没有待应答的请求，或请求已过期
if not pending_requester or pending_expires <= now then
  redis.call('HDEL', key, 'pending_requester', 'pending_priority', 'pending_expires_at', 'pending_allow_takeover')
  -- 租约 TTL 回到剩余时间
  local remain = expire_at - now
  if remain > 0 then
    redis.call('PEXPIRE', key, remain)
  end
  return {0, ''}
end

redis.call('HDEL', key, 'pending_requester', 'pending_priority', 'pending_expires_at', 'pending_allow_takeover')

if decision == 'yield' then
  -- 转移所有权给请求人；接管位继承请求人申请时的声明
  redis.call('HSET', key,
    'holder', pending_requester,
    'priority', pending_priority,
    'acquired_at', now,
    'expire_at', now + lease,
    'allow_takeover', pending_allow)
  redis.call('PEXPIRE', key, lease)
  return {1, pending_requester}
end

-- reject：维持原状，TTL 回到租约剩余时间
local remain = expire_at - now
if remain > 0 then
  redis.call('PEXPIRE', key, remain)
end
return {0, pending_requester}
