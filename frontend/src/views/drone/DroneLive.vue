<!-- @ts-check -->
<template>
  <PageView
    class="live-page"
    title="实时飞行"
    :subtitle="selected ? selected.name || selected.drone_tag : '未选择无人机'"
  >
    <template #toolbar>
      <el-tag v-if="selected" size="small" :type="selected.online ? 'success' : 'info'">
        {{ selected.online ? '在线' : '离线' }}
      </el-tag>
      <el-radio-group v-model="mapMode" size="small">
        <el-radio-button value="2d">2D</el-radio-button>
        <el-radio-button value="3d">3D</el-radio-button>
      </el-radio-group>
      <el-select
        v-model="routeId"
        size="small"
        clearable
        placeholder="不显示航线"
        style="width: 180px"
      >
        <el-option
          v-for="r in store.routes"
          :key="r.id"
          :label="`${r.name} · ${r.waypoints.length} 点`"
          :value="r.id"
        />
      </el-select>
      <span v-if="selectedRoute" class="route-transit">
        距起点 {{ formatDistance(transitMeters) }}
      </span>
      <el-tag :type="store.wsConnected ? 'success' : 'info'" effect="plain">
        WS {{ store.wsConnected ? '已连接' : '未连接' }}
      </el-tag>
      <el-button :icon="Refresh" @click="refresh">刷新</el-button>
      <el-button :icon="Aim" :disabled="!telemetry" @click="locate">定位</el-button>
    </template>

    <div class="live-body">
      <aside class="drone-rail">
        <div class="rail-title">机队</div>
        <div
          v-for="d in store.drones"
          :key="d.drone_tag"
          class="rail-item"
          :class="{ active: d.drone_tag === selectedId }"
          @click="onDroneSelect(d.drone_tag)"
        >
          <span class="status-dot" :class="d.online ? 'online' : 'offline'"></span>
          <div class="rail-main">
            <div class="rail-name">{{ d.name || d.drone_tag }}</div>
            <div class="rail-meta">
              {{ d.mode || '—' }}
              <span v-if="d.last_telemetry"> · {{ Math.round(d.last_telemetry.battery_pct || 0) }}%</span>
            </div>
          </div>
        </div>
        <EmptyState v-if="store.drones.length === 0" title="暂无无人机" />
      </aside>

      <div class="globe-area">
        <Map2D
          v-if="mapMode === '2d'"
          ref="map2dRef"
          :drones="store.drones"
          :selected-id="selectedId"
          :fences="store.fences"
          :route="liveRoute"
          auto-fit-route
          :draw-mode="pickMode ? 'waypoint' : 'none'"
          :draft-points="pickMode && gotoForm.lat ? [{ lon: gotoForm.lon, lat: gotoForm.lat }] : []"
          @map-click="onMapClick"
          @select="onDroneSelect"
        />
        <CesiumGlobe
          v-else
          ref="globeRef"
          :drones="store.drones"
          :selected-id="selectedId"
          :fences="store.fences"
          :route="liveRoute"
          auto-fit-route
          :draw-mode="pickMode ? 'waypoint' : 'none'"
          :draft-points="pickMode && gotoForm.lat ? [{ lon: gotoForm.lon, lat: gotoForm.lat, alt: gotoForm.alt }] : []"
          @map-click="onMapClick"
          @select="onDroneSelect"
        >
          <template #hint>
            <el-tag v-if="pickMode" type="warning" effect="dark">点击地图选择目标点</el-tag>
          </template>
        </CesiumGlobe>
        <el-tag
          v-if="mapMode === '2d' && pickMode"
          class="map-hint"
          type="warning"
          effect="dark"
        >点击地图选择目标点</el-tag>

        <DroneVideoPopup
          :drone="videoDrone"
          :visible="videoOpen"
          @close="closeDroneVideo"
        />
      </div>

      <aside class="panel-rail">
        <div class="panel">
          <div class="panel-head">
            <span>遥测</span>
            <span class="panel-time">{{ telemetry ? formatTime(telemetry.ts_ms) : '无数据' }}</span>
          </div>
          <template v-if="telemetry">
            <div class="telemetry-grid">
              <div class="t-item"><span>模式</span><b>{{ telemetry.mode || '—' }}</b></div>
              <div class="t-item"><span>飞控</span><b>{{ (telemetry.autopilot || '—').toUpperCase() }}</b></div>
              <div class="t-item"><span>高度</span><b>{{ telemetry.alt_amsl?.toFixed(1) }} m</b></div>
              <div class="t-item"><span>相对高度</span><b>{{ telemetry.rel_alt?.toFixed(1) }} m</b></div>
              <div class="t-item"><span>速度</span><b>{{ speed?.toFixed(1) }} m/s</b></div>
              <div class="t-item"><span>卫星</span><b>{{ telemetry.satellites || 0 }}</b></div>
              <div class="t-item"><span>经度</span><b class="mono">{{ telemetry.lon?.toFixed(6) }}</b></div>
              <div class="t-item"><span>纬度</span><b class="mono">{{ telemetry.lat?.toFixed(6) }}</b></div>
              <div class="t-item"><span>航向</span><b>{{ (((telemetry.yaw || 0) * 180) / Math.PI).toFixed(0) }}°</b></div>
              <div class="t-item"><span>链路</span><b>{{ telemetry.link_quality || 0 }}%</b></div>
            </div>
            <div class="battery-block">
              <div class="battery-row">
                <span>电池</span>
                <b>{{ Math.round(telemetry.battery_pct || 0) }}% · {{ (telemetry.voltage || 0).toFixed(1) }}V</b>
              </div>
              <el-progress
                :percentage="Math.round(telemetry.battery_pct || 0)"
                :status="telemetry.battery_pct <= 20 ? 'exception' : telemetry.battery_pct <= 40 ? 'warning' : 'success'"
                :stroke-width="8"
              />
            </div>
          </template>
          <EmptyState v-else title="尚未收到遥测" />
        </div>

        <div class="panel">
          <div class="panel-head">
            <span>控制权</span>
            <el-tag
              v-if="control?.held"
              :type="control.granted ? 'success' : 'warning'"
              size="small"
            >
              {{ control.granted ? '你持有' : `${control.holder} 持有` }}
            </el-tag>
            <el-tag v-else type="info" size="small">未持有</el-tag>
          </div>
          <div class="control-row">
            <el-button
              size="small"
              type="primary"
              :disabled="!selected || control?.held"
              @click="acquire"
            >申请控制</el-button>
            <el-button size="small" :disabled="!control?.granted" @click="release">释放</el-button>
          </div>
          <div class="control-hint" v-if="control?.held">
            优先级 P{{ control.priority }} · 剩余租约 {{ leaseRemain }}s
            <span v-if="control.expire_at_ms"> · {{ formatTime(control.expire_at_ms) }} 到期</span>
            <el-tag v-if="control.allow_takeover === false" type="warning" size="small">禁止自动接管</el-tag>
            <el-tooltip v-if="control.device_exclusive === false" :content="DEVICE_EXCLUSIVE_WARNING" placement="top">
              <el-tag type="danger" size="small">非独占</el-tag>
            </el-tooltip>
          </div>
          <div class="control-hint" v-else>飞行指令前需要先申请控制权</div>
        </div>

        <div class="panel">
          <div class="panel-head"><span>飞行指令</span></div>
          <div class="cmd-grid">
            <el-button type="success" :disabled="!canCommand" @click="takeoff">起飞</el-button>
            <el-button type="warning" :disabled="!canCommand" @click="land">降落</el-button>
            <el-button type="danger" :disabled="!canCommand" @click="rtl">返航</el-button>
            <el-button :disabled="!canCommand" @click="togglePick">
              {{ pickMode ? '取消选点' : '地图选点' }}
            </el-button>
          </div>
          <div class="cmd-grid">
            <el-button type="warning" plain :disabled="!canCommand || !missionActive" @click="stopMission">
              停止任务
            </el-button>
          </div>
          <div class="route-offset-row" v-if="missionActive || mission">
            <span>任务进度</span>
            <el-progress
              style="flex: 1"
              :percentage="missionPercent"
              :format="() => (mission ? `${mission.seq}/${mission.total}` : '0/0')"
            />
            <span>{{ mission?.phase || '' }}</span>
          </div>
          <div class="route-offset-row">
            <span>横向偏移</span>
            <el-input-number
              v-model="routeOffset"
              :min="-200"
              :max="200"
              :step="10"
              size="small"
              controls-position="right"
              style="width: 110px"
            />
            <span>m（正右负左）</span>
          </div>
          <el-button
            class="route-exec-btn"
            type="primary"
            plain
            :disabled="!canCommand || !selectedRoute"
            @click="executeSelectedRoute()"
          >
            {{ selectedRoute ? `执行航线：${selectedRoute.name}` : '执行航线（请先选择航线）' }}
          </el-button>
          <div class="goto-form">
            <el-input-number v-model="gotoForm.lat" :precision="6" :step="0.0001" controls-position="right" placeholder="纬度" />
            <el-input-number v-model="gotoForm.lon" :precision="6" :step="0.0001" controls-position="right" placeholder="经度" />
            <el-input-number v-model="gotoForm.alt" :min="1" :max="500" controls-position="right" placeholder="高度" />
            <el-button type="primary" :disabled="!canCommand" @click="goto">定点飞行</el-button>
          </div>
          <div class="yaw-form">
            <el-input-number v-model="bodyYaw" :min="0" :max="359" :step="15" controls-position="right" />
            <el-button :disabled="!canCommand" @click="turnBody">机体转向</el-button>
            <span>°（绝对航向）</span>
          </div>

          <div class="panel-subhead">云台</div>
          <div class="gimbal-form">
            <el-input-number v-model="gimbal.pitch" :min="-90" :max="90" controls-position="right" />
            <el-input-number v-model="gimbal.yaw" :min="-180" :max="180" controls-position="right" />
            <el-button :disabled="!canCommand" @click="gimbalMove">云台转向</el-button>
          </div>

          <div class="panel-subhead">相机</div>
          <div class="cmd-grid">
            <el-button @click="camera('photo')">拍照</el-button>
            <el-button @click="camera('video_start')">录像</el-button>
            <el-button @click="camera('video_stop')">停止录像</el-button>
          </div>
        </div>

        <div class="panel">
          <div class="panel-head"><span>最近指令</span></div>
          <EmptyState v-if="recentCommands.length === 0" title="暂无指令" />
          <div v-for="c in recentCommands" :key="c.cmd_id" class="cmd-item">
            <span class="cmd-kind">{{ c.kind || c.cmd_id?.slice(0, 8) }}</span>
            <el-tag size="small" :type="statusType(c.status)">{{ c.status }}</el-tag>
            <span class="cmd-msg">{{ c.message }}</span>
          </div>
        </div>
      </aside>
    </div>

    <LeaseDialog
      v-model="leaseDialogVisible"
      v-model:allow-takeover="allowTakeover"
      :drone-tag="selectedId"
      :drone-name="selected?.name || selectedId"
      :default-seconds="leaseSeconds"
      @confirm="onLeaseConfirm"
    />
  </PageView>
</template>

<script setup>
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { ElMessageBox } from 'element-plus'
import { Aim, Refresh } from '@element-plus/icons-vue'
import { useDroneStore } from '../../stores/droneStore'
import { useToast } from '../../composables/useToast'
import { DEFAULT_LEASE_SECONDS, DEVICE_EXCLUSIVE_WARNING } from '../../utils/droneLease'
import { droneVideoAvailability } from '../../utils/droneVideo.js'
import CesiumGlobe from '../../components/drone/CesiumGlobe.vue'
import Map2D from '../../components/drone/Map2D.vue'
import DroneVideoPopup from '../../components/drone/DroneVideoPopup.vue'
import LeaseDialog from '../../components/drone/LeaseDialog.vue'
import PageView from '../../components/common/PageView.vue'
import EmptyState from '../../components/common/EmptyState.vue'

const store = useDroneStore()
const route = useRoute()
const toast = useToast()
const globeRef = ref(null)
const map2dRef = ref(null)
const mapMode = ref('3d')
const selectedId = ref('')
const routeId = ref('')
const pickMode = ref(false)
const gotoTargetSelected = ref(false)
const videoOpen = ref(false)
const videoDroneTag = ref('')
const gotoForm = reactive({ lat: 31.2304, lon: 121.4737, alt: 30 })
const gimbal = reactive({ pitch: -30, yaw: 0 })
const bodyYaw = ref(0)
const leaseSeconds = ref(DEFAULT_LEASE_SECONDS)
const allowTakeover = ref(true)
const leaseDialogVisible = ref(false)

const selected = computed(() =>
  store.drones.find(d => d.drone_tag === selectedId.value) || null
)
const videoDrone = computed(() =>
  store.drones.find(d => d.drone_tag === videoDroneTag.value) || null
)
const telemetry = computed(() =>
  telemetryFor(selectedId.value)
)
const control = computed(() =>
  store.getControl(selectedId.value, 'flight')
)
const liveRoute = computed(() => {
  const r = store.routes.find((x) => x.id === routeId.value)
  if (!r || !routeAppliesToSelected(r)) return []
  return r.waypoints || []
})
const routeOffset = ref(0)

const END_ACTION_LABELS = {
  hold: '在终点悬停',
  rtl: '自动返航',
  land: '在终点降落',
}
const selectedRoute = computed(
  () => store.routes.find((x) => x.id === routeId.value) || null
)
const transitMeters = computed(() => {
  const t = telemetry.value
  const w = selectedRoute.value?.waypoints?.[0]
  if (!t || !w || !Number(t.lat) || !Number(t.lon)) return 0
  return haversineMeters(Number(t.lat), Number(t.lon), Number(w.lat), Number(w.lon))
})
const canCommand = computed(() => !!selected.value && selected.value.online)
const now = ref(Date.now())
const leaseRemain = computed(() => {
  now.value
  const c = control.value
  if (!c?.held || !c.expire_at_ms) return 0
  return Math.max(0, Math.round((c.expire_at_ms - Date.now()) / 1000))
})
let leaseTimer = null
onMounted(() => {
  leaseTimer = setInterval(() => {
    now.value = Date.now()
  }, 1000)
})
onUnmounted(() => {
  if (leaseTimer) clearInterval(leaseTimer)
})
const speed = computed(() => {
  const t = telemetry.value
  if (!t) return 0
  return Math.sqrt((t.vx || 0) ** 2 + (t.vy || 0) ** 2 + (t.vz || 0) ** 2)
})
const recentCommands = computed(() =>
  Object.values(store.commands)
    .filter(c => !c.drone_tag || c.drone_tag === selectedId.value)
    .sort((a, b) => (b.ts_ms || 0) - (a.ts_ms || 0))
    .slice(0, 8)
)

watch(() => store.drones, () => {
  if (!selectedId.value && store.drones.length > 0) {
    select(route.query.device || store.drones[0].drone_tag)
  }
}, { immediate: true })

watch(() => route.query.device, (id) => {
  if (id) select(id)
})

function telemetryFor(id) {
  if (!id) return null
  return store.telemetry[id] || store.drones.find(d => d.drone_tag === id)?.last_telemetry || null
}

function select(id) {
  selectedId.value = id
  gotoTargetSelected.value = false
  const t = telemetryFor(id)
  if (t && t.lat && t.lon) {
    gotoForm.lat = t.lat
    gotoForm.lon = t.lon
    gotoForm.alt = Math.max(10, Math.round(t.rel_alt || 30))
  }
  store.fetchControl(id, 'flight')
  loadRoutes(id)
}

async function loadRoutes(id) {
  if (!id) return
  try {
    await store.fetchRoutes(id)
  } catch (e) {
    return
  }
  // 航线必须显式选择：自动选中会让「未选航线」分支永远不成立。
  if (!store.routes.some((r) => r.id === routeId.value)) {
    routeId.value = ''
  }
}

function onDroneSelect(id) {
  select(id)
  openDroneVideo(id)
}

function openDroneVideo(id) {
  const drone = store.drones.find(d => d.drone_tag === id)
  const availability = droneVideoAvailability(drone)
  if (!availability.ok) {
    videoOpen.value = false
    if (availability.reason === 'offline') {
      toast.warning('无人机离线，暂时无法查看实时视频')
    } else if (availability.reason === 'no_camera') {
      toast.warning('该无人机未关联摄像头')
    }
    return
  }
  videoDroneTag.value = id
  videoOpen.value = true
}

function closeDroneVideo() {
  videoOpen.value = false
}

watch(
  () => videoDrone.value?.online,
  (online) => {
    if (videoOpen.value && online === false) videoOpen.value = false
  },
)

function refresh() {
  store.fetchDrones()
  if (selectedId.value) {
    loadRoutes(selectedId.value)
  }
}

function locate() {
  const t = telemetry.value
  if (!t || !t.lat || !t.lon) return
  if (mapMode.value === '2d') map2dRef.value?.flyTo(t.lon, t.lat, 15)
  else globeRef.value?.flyTo(t.lon, t.lat, 300000)
}

function togglePick() {
  pickMode.value = !pickMode.value
}

function onMapClick({ lon, lat }) {
  if (!pickMode.value) return
  gotoForm.lon = Number(lon.toFixed(6))
  gotoForm.lat = Number(lat.toFixed(6))
  gotoTargetSelected.value = true
  pickMode.value = false
  toast.success('目标点已选择')
}

async function ensureControl() {
  if (control.value?.granted) return true
  const c = await store.acquireControl(selectedId.value, 'flight', 10, leaseSeconds.value)
  return !!c?.granted
}

async function maybeCommand(kind, params, confirmText) {
  if (!canCommand.value) {
    toast.warning('无人机不在线')
    return false
  }
  if (!(await ensureControl())) return false
  if (confirmText) {
    try {
      await ElMessageBox.confirm(confirmText, '指令确认', {
        type: 'warning',
        confirmButtonText: '执行',
        cancelButtonText: '取消',
      })
    } catch (e) {
      return false
    }
  }
  const reply = await store.sendCommand(selectedId.value, kind, params)
  return !!reply
}

function confirmTextFor(kind, detail) {
  const t = telemetry.value
  const home = t && t.home_lat
    ? `返航点 ${Number(t.home_lat).toFixed(6)}, ${Number(t.home_lon).toFixed(6)}（${Math.round(Number(t.home_alt || 0))}m）`
    : '返航点未知'
  return `${detail}\n高度：${gotoForm.alt}m（相对起飞点）\n${home}\n确认执行 ${kind} 指令？`
}

function takeoff() {
  const r = selectedRoute.value
  if (r) {
    if (r.enabled === false) {
      toast.warning('该航线已禁用，请先在航线规划中启用')
      return
    }
    if (!routeAppliesToSelected(r)) {
      toast.warning('所选航线不适用于当前无人机')
      return
    }
    executeSelectedRoute({ fromTakeoff: true })
    return
  }
  if (gotoTargetSelected.value) {
    // 已选定点目标：先起飞，再飞往该点。
    takeoffThenGoto()
    return
  }
  ElMessageBox.prompt('起飞高度（米，相对 home）', '起飞', {
    inputValue: String(gotoForm.alt || 30),
    inputPattern: /^\d+(\.\d+)?$/,
    inputErrorMessage: '请输入数字',
  }).then(async ({ value }) => {
    await maybeCommand('takeoff', { alt: value }, confirmTextFor('起飞', `起飞到 ${value}m`))
  }).catch(() => {})
}

async function takeoffThenGoto() {
  const alt = gotoForm.alt || 30
  const ok = await maybeCommand(
    'takeoff',
    { alt: String(alt) },
    confirmTextFor('起飞并飞往目标点', `起飞到 ${alt}m 后飞往 ${gotoForm.lat}, ${gotoForm.lon}`),
  )
  if (!ok) return
  await maybeCommand(
    'goto',
    { lat: String(gotoForm.lat), lon: String(gotoForm.lon), alt: String(alt) },
    confirmTextFor('定点飞行', `飞往 ${gotoForm.lat}, ${gotoForm.lon}`),
  )
}

const mission = computed(() => store.missions[selectedId.value] || null)
const missionActive = computed(
  () => mission.value?.phase === 'running' || mission.value?.phase === 'uploading',
)
const missionPercent = computed(() => {
  const m = mission.value
  if (!m || !m.total) return 0
  return Math.min(100, Math.round(((m.seq + 1) / m.total) * 100))
})

async function stopMission() {
  const action = await pickStopAction()
  if (!action) return
  await maybeCommand('mission_stop', { action }, `确认停止当前任务并执行「${action}」？`)
}

function pickStopAction() {
  return ElMessageBox.prompt('停止后动作：hold 悬停 / rtl 返航 / land 降落', '停止任务', {
    inputValue: 'hold',
    inputPattern: /^(hold|rtl|land)$/,
    inputErrorMessage: '只能输入 hold / rtl / land',
  })
    .then(({ value }) => value.trim().toLowerCase())
    .catch(() => null)
}

function routeAppliesToSelected(r) {
  const tags = Array.isArray(r?.drone_tags) ? r.drone_tags : []
  return tags.length === 0 || tags.includes(selectedId.value)
}

function land() {
  return maybeCommand('land', {}, confirmTextFor('降落', '让无人机降落'))
}

function rtl() {
  return maybeCommand('rtl', {}, confirmTextFor('返航', '让无人机返航'))
}

function goto() {
  if (!telemetry.value?.armed) {
    toast.warning('无人机尚未解锁/起飞，请先起飞')
    return
  }
  return maybeCommand(
    'goto',
    { lat: String(gotoForm.lat), lon: String(gotoForm.lon), alt: String(gotoForm.alt) },
    confirmTextFor('定点飞行', `飞往 ${gotoForm.lat}, ${gotoForm.lon}`)
  )
}

async function executeSelectedRoute({ fromTakeoff = false } = {}) {
  const r = selectedRoute.value
  if (!r) {
    toast.warning('请先在顶部选择航线')
    return
  }
  if (r.enabled === false) {
    toast.warning('该航线已禁用，请先在航线规划中启用')
    return
  }
  if (!canCommand.value) {
    toast.warning('无人机不在线')
    return
  }
  if (!(await ensureControl())) return
  const startAlt = Math.round(Math.max(5, Number(r.waypoints?.[0]?.alt) || 0))
  try {
    await ElMessageBox.confirm(
      (fromTakeoff ? `将先起飞并爬升至 ${startAlt}m，再飞往起点并按航线飞行。\n` : '') +
        `执行航线「${r.name}」？共 ${r.waypoints.length} 个航点。\n` +
        `本次仅执行当前选中的无人机（${selected.value?.name || selectedId.value}）。\n` +
        `当前位置距起点 ${formatDistance(transitMeters.value)}，任务会先飞往起点，再按航点执行；` +
        `横向偏移 ${routeOffset.value}m；` +
        `结束后${END_ACTION_LABELS[r.end_action] || END_ACTION_LABELS.hold}。` +
        '（必要时服务端会自动起飞并延长租约）',
      fromTakeoff ? '起飞并执行航线' : '执行航线',
      { type: 'warning', confirmButtonText: '执行', cancelButtonText: '取消' }
    )
  } catch (e) {
    return
  }
  try {
    await store.executeRoute(r.id, selectedId.value, routeOffset.value)
    store.fetchControl(selectedId.value, 'flight')
  } catch (e) {
    toast.error(e?.response?.data?.message || e?.message || '航线执行失败')
  }
}

function haversineMeters(lat1, lon1, lat2, lon2) {
  const R = 6371000
  const rad = Math.PI / 180
  const dLat = (lat2 - lat1) * rad
  const dLon = (lon2 - lon1) * rad
  const h =
    Math.sin(dLat / 2) ** 2 +
    Math.cos(lat1 * rad) * Math.cos(lat2 * rad) * Math.sin(dLon / 2) ** 2
  return 2 * R * Math.asin(Math.min(1, Math.sqrt(h)))
}

/** @param {number} meters */
function formatDistance(meters) {
  const m = Number(meters) || 0
  return m >= 1000 ? `${(m / 1000).toFixed(2)} km` : `${Math.round(m)} m`
}

async function turnBody() {
  await maybeCommand(
    'yaw',
    { angle: String(bodyYaw.value), speed: '30' },
    `机体转向到 ${bodyYaw.value}°？`
  )
}

async function gimbalMove() {
  if (!canCommand.value) {
    toast.warning('无人机不在线')
    return
  }
  if (!(await ensureControlGimbal())) return
  try {
    await ElMessageBox.confirm(
      `云台转到 pitch ${gimbal.pitch}° / yaw ${gimbal.yaw}°？`,
      '指令确认',
      { type: 'warning', confirmButtonText: '执行', cancelButtonText: '取消' }
    )
  } catch (e) {
    return
  }
  await store.sendCommand(selectedId.value, 'gimbal', {
    pitch: String(gimbal.pitch),
    yaw: String(gimbal.yaw),
  })
}

async function ensureControlGimbal() {
  if (store.getControl(selectedId.value, 'gimbal')?.granted) return true
  const c = await store.acquireControl(selectedId.value, 'gimbal', 5, leaseSeconds.value)
  return !!c?.granted
}

async function camera(action) {
  if (!canCommand.value) {
    toast.warning('无人机不在线')
    return
  }
  if (!(await ensureControlGimbal())) return
  try {
    await ElMessageBox.confirm(`确认执行相机动作 ${action}？`, '指令确认', {
      type: 'warning',
      confirmButtonText: '执行',
      cancelButtonText: '取消',
    })
  } catch (e) {
    return
  }
  await store.sendCommand(selectedId.value, 'camera', { action })
}

function acquire() {
  if (!selectedId.value) return
  leaseDialogVisible.value = true
}

async function onLeaseConfirm(seconds) {
  leaseSeconds.value = seconds
  const res = await store.acquireControl(selectedId.value, 'flight', 10, seconds, allowTakeover.value)
  if (!res?.granted) {
    toast.warning(res?.reason || '控制权被占用')
  } else {
    toast.success(`已获得控制权，${Math.round(seconds / 60)} 分钟后到期`)
  }
  await store.fetchControl(selectedId.value, 'flight')
}

function release() {
  store.releaseControl(selectedId.value, 'flight')
}

function formatTime(ms) {
  if (!ms) return '—'
  return new Date(ms).toLocaleTimeString('zh-CN', { hour12: false })
}

function statusType(status) {
  if (['accepted', 'succeeded', 'sent'].includes(status)) return 'success'
  if (['failed', 'rejected', 'timeout'].includes(status)) return 'danger'
  return 'warning'
}

onMounted(async () => {
  await Promise.all([store.fetchDrones(), store.fetchFences()])
  store.connectWs()
  const id = route.query.device || store.drones[0]?.drone_tag
  if (id) select(id)
})
</script>

<style scoped>
.live-page {
  background: var(--bg-base);
}
.live-body {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: 220px minmax(0, 1fr) 340px;
  gap: 10px;
  padding: 10px;
}
.drone-rail,
.panel-rail {
  min-height: 0;
  overflow-y: auto;
  border: 1px solid var(--border);
  border-radius: 0;
  background: var(--bg-surface);
}
.drone-rail {
  padding: 10px;
}
.rail-title {
  font-size: 12px;
  color: var(--text-muted);
  margin-bottom: 8px;
}
.rail-item {
  display: flex;
  gap: 10px;
  padding: 10px;
  border-radius: 0;
  cursor: pointer;
  border: 1px solid transparent;
  margin-bottom: 6px;
}
.rail-item:hover {
  background: var(--bg-elevated);
}
.rail-item.active {
  border-color: var(--color-accent);
  background: var(--bg-elevated);
}
.rail-main {
  min-width: 0;
}
.rail-name {
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.rail-meta {
  font-size: 11px;
  color: var(--text-muted);
  font-family: var(--font-mono);
  margin-top: 2px;
}
.globe-area {
  position: relative;
  min-height: 0;
  border-radius: 0;
  overflow: hidden;
  border: 1px solid var(--border);
}
.globe-area :deep(.cesium-globe),
.globe-area :deep(.drone-map2d) {
  height: 100%;
}
.map-hint {
  position: absolute;
  top: 12px;
  left: 12px;
  z-index: 5;
}
.route-transit {
  font-size: 11px;
  color: var(--text-muted);
  font-family: var(--font-mono);
  white-space: nowrap;
}
.panel-rail {
  padding: 10px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.panel {
  border: 1px solid var(--border);
  border-radius: 0;
  padding: 10px;
  background: var(--bg-base);
}
.panel-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 12px;
  font-weight: 600;
  margin-bottom: 8px;
}
.panel-time {
  font-family: var(--font-mono);
  font-size: 10px;
  color: var(--text-muted);
}
.telemetry-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 6px 10px;
}
.t-item {
  display: flex;
  flex-direction: column;
  gap: 2px;
  font-size: 11px;
  color: var(--text-muted);
}
.t-item b {
  font-size: 12px;
  color: var(--text-primary);
  font-family: var(--font-mono);
}
.mono {
  font-family: var(--font-mono);
}
.battery-block {
  margin-top: 10px;
}
.battery-row {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
  color: var(--text-muted);
  margin-bottom: 4px;
}
.control-row {
  display: flex;
  gap: 8px;
}
.control-hint {
  margin-top: 6px;
  font-size: 11px;
  color: var(--text-muted);
}
.cmd-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
}
.route-exec-btn {
  width: 100%;
  margin-top: 8px;
}
.route-offset-row {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-top: 8px;
  font-size: 11px;
  color: var(--text-muted);
}
.goto-form,
.gimbal-form {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 8px;
  margin-top: 8px;
}
.goto-form :deep(.el-input-number),
.gimbal-form :deep(.el-input-number) {
  width: 100%;
}
.yaw-form {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 8px;
}
.yaw-form :deep(.el-input-number) {
  flex: 1;
}
.yaw-form span {
  font-size: 11px;
  color: var(--text-muted);
  white-space: nowrap;
}
.panel-subhead {
  font-size: 11px;
  color: var(--text-muted);
  margin: 10px 0 2px;
}
.cmd-item {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  padding: 4px 0;
  border-bottom: 1px dashed var(--border);
}
.cmd-kind {
  font-family: var(--font-mono);
  min-width: 48px;
}
.cmd-msg {
  color: var(--text-muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.empty-hint {
  font-size: 11px;
  color: var(--text-muted);
}
@media (max-width: 1280px) {
  .live-body {
    grid-template-columns: 180px minmax(0, 1fr) 300px;
  }
}
</style>
