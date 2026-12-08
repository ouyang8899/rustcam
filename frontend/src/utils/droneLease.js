// @ts-check
export const LEASE_OPTIONS = [
  { label: '1 分钟', value: 60 },
  { label: '3 分钟', value: 180 },
  { label: '5 分钟', value: 300 },
  { label: '10 分钟', value: 600 },
  { label: '30 分钟', value: 1800 },
  { label: '1 小时', value: 3600 },
]

export const DEFAULT_LEASE_SECONDS = 300

// 设备层排他失效时的提示文案。
export const DEVICE_EXCLUSIVE_WARNING = '检测到外部 GCS 接入，本平台控制权不构成设备级排他'
