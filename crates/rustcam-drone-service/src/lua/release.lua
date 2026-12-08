-- KEYS[1] = control:{drone_tag}:{control_type}
-- ARGV[1] = holder, ARGV[2] = now_ms, ARGV[3] = lease_ms
-- 返回 {released(0|1), 继承控制权的请求人或空串}
local key = KEYS[1]
local now = tonumber(ARGV[2])
local lease = tonumber(ARGV[3])

local cur = redis.call('HMGET', key, 'holder', 'pending_requester', 'pending_expires_at',
                       'pending_priority', 'pending_allow_takeover')
local cur_holder = cur[1]
local pending_requester = cur[2]
local pending_expires = tonumber(cur[3] or '0')
local pending_priority = tonumber(cur[4] or '0')
local pending_allow = tonumber(cur[5] or '1')

if cur_holder ~= ARGV[1] then
  return {0, ''}
end

-- 有未过期的交接请求：控制权真正移交给请求人（让出语义）
if pending_requester and pending_expires > now then
  redis.call('HSET', key,
    'holder', pending_requester,
    'priority', pending_priority,
    'acquired_at', now,
    'expire_at', now + lease,
    'allow_takeover', pending_allow)
  redis.call('HDEL', key, 'pending_requester', 'pending_priority',
             'pending_expires_at', 'pending_allow_takeover')
  redis.call('PEXPIRE', key, lease)
  return {1, pending_requester}
end

redis.call('DEL', key)
return {1, ''}
