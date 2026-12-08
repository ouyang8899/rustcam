-- KEYS[1] = control:{device_id}:{control_type}
-- ARGV[1] = holder, ARGV[2] = priority, ARGV[3] = now_ms, ARGV[4] = lease_ms
-- ARGV[5] = allow_takeover(0|1)
-- 返回 {granted(0|1), 被抢占者}
local key    = KEYS[1]
local holder = ARGV[1]
local prio   = tonumber(ARGV[2])
local now    = tonumber(ARGV[3])
local lease  = tonumber(ARGV[4])
local allow  = tonumber(ARGV[5])

local cur = redis.call('HMGET', key, 'holder', 'priority')
local old_holder = cur[1]
local old_prio   = tonumber(cur[2] or '0')

if not old_holder or prio > old_prio then
  redis.call('HSET', key,
    'holder', holder,
    'priority', prio,
    'acquired_at', now,
    'expire_at', now + lease,
    'allow_takeover', allow)
  -- 抢占成功后旧持有者已失去控制权，残留的交接请求必须清除，
  -- 否则下次释放会把控制权错误地交给已被抢占掉的那个请求人
  redis.call('HDEL', key, 'pending_requester', 'pending_priority', 'pending_expires_at', 'pending_allow_takeover')
  redis.call('PEXPIRE', key, lease)
  return {1, old_holder or ''}
end

return {0, old_holder}
