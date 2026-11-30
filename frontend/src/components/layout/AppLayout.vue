<template>
  <div class="app-shell">
    <AppSidebar />
    <div class="app-content">
      <div class="app-header">
        <div class="header-left">
          <el-icon><FolderOpened /></el-icon>
          <span>{{ pageTitle }}</span>
        </div>
        <div class="header-right">
          <span class="time-display">{{ currentTime }}</span>
        </div>
      </div>
      <div class="app-body">
        <router-view />
      </div>
    </div>
  </div>
</template>

<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { useRoute } from 'vue-router'
import { FolderOpened } from '@element-plus/icons-vue'
import AppSidebar from './AppSidebar.vue'

const route = useRoute()
const currentTime = ref('')
let timer = null

const routeNames = {
  '/': '系统概览',
  '/devices': '设备列表',
  '/streams': '流列表',
  '/sessions': '实时会话',
  '/recordings': '录像管理',
  '/recordings/files': '录像文件',
  '/recording-policies': '录制策略',
  '/recording-playback': '录像回放',
  '/servers': '媒体服务器',
  '/public': '公开直播',
  '/video-wall': '监控墙',
  '/video-wall/designer': '布局设计',
  '/vision/servers': '视觉检测 · 服务器状态',
  '/vision/tasks': '视觉检测 · 任务管理',
  '/vision/results': '视觉检测 · 分析记录',
  '/vision/alarms': '视觉检测 · 视觉告警',
  '/users': '用户管理',
  '/login-sessions': '登录会话',
  '/settings': '系统设置',
  '/drone/drones': '无人机',
  '/drone/adapters': '接入适配器',
  '/drone/control': '控制权管理',
  '/drone/live': '实时飞行',
  '/drone/routes': '航线规划',
  '/drone/fences': '电子围栏',
  '/drone/alerts': '告警与审计',
  '/drone/replay': '轨迹回放',
}

const pageTitle = computed(() => {
  const path = route.path
  if (routeNames[path]) return routeNames[path]
  for (const [key, val] of Object.entries(routeNames).sort((a,b) => b[0].length - a[0].length)) {
    if (path.startsWith(key)) return val
  }
  return 'RustCam'
})

function updateTime() {
  currentTime.value = new Date().toLocaleString('zh-CN', {
    year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false
  })
}

onMounted(() => {
  updateTime()
  timer = setInterval(updateTime, 1000)
})

onUnmounted(() => {
  if (timer) clearInterval(timer)
})
</script>

<style scoped>
.app-shell {
  display: flex;
  height: 100%;
  width: 100%;
  overflow: hidden;
}

.app-content {
  flex: 1;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  min-width: 0;
}

.app-body {
  flex: 1;
  overflow: hidden;
  position: relative;
}

.time-display {
  font-family: var(--font-mono);
  font-size: var(--text-sm);
  color: var(--text-muted);
}
</style>
