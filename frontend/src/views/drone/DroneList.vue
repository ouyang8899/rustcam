<!-- @ts-check -->
<template>
  <PageView title="无人机" subtitle="移动眼 · 飞控接入与任务调度">
    <template #toolbar>
      <el-button :icon="Refresh" @click="refresh">刷新</el-button>
      <el-button type="primary" :icon="Plus" @click="openEditor()">新增无人机</el-button>
    </template>

    <div class="stat-grid">
      <div class="stat-card">
        <div class="stat-label">无人机总数</div>
        <div class="stat-value">{{ store.drones.length }}</div>
      </div>
      <div class="stat-card">
        <div class="stat-label">在线</div>
        <div class="stat-value online">{{ store.onlineCount }}</div>
      </div>
      <div class="stat-card">
        <div class="stat-label">已解锁</div>
        <div class="stat-value warn">{{ armedCount }}</div>
      </div>
      <div class="stat-card">
        <div class="stat-label">围栏 / 航线</div>
        <div class="stat-value">{{ store.fences.length }} / {{ store.routes.length }}</div>
      </div>
    </div>

    <DataCard>
      <EmptyState v-if="!store.loading && store.drones.length === 0" title="还没有无人机档案">
        <template #action>
          <el-button type="primary" @click="openEditor()">创建第一架无人机</el-button>
        </template>
      </EmptyState>

      <el-table v-else v-loading="store.loading" :data="pagedDrones" class="drone-table" border stripe size="small">
      <el-table-column label="名称" min-width="190">
        <template #default="{ row }">
          <div class="drone-name-cell">
            <span class="status-dot" :class="row.online ? 'online' : 'offline'"></span>
            <div class="drone-name-main">
              <div class="drone-name">{{ row.name || '未命名无人机' }}</div>
              <div class="drone-id" data-testid="drone-tag">{{ row.drone_tag }}</div>
            </div>
          </div>
        </template>
      </el-table-column>
      <el-table-column prop="model" label="机型" min-width="110" show-overflow-tooltip>
        <template #default="{ row }">{{ row.model || '—' }}</template>
      </el-table-column>
      <el-table-column label="飞控 / 模式" min-width="150">
        <template #default="{ row }">
          <div class="fc-cell">
            <el-tag size="small" effect="plain">
              {{ (row.autopilot_detected || row.autopilot || 'unknown').toUpperCase() }}
            </el-tag>
            <span class="mode-text">{{ row.mode || '—' }}</span>
          </div>
        </template>
      </el-table-column>
      <el-table-column label="状态" width="100">
        <template #default="{ row }">
          <el-tag v-if="!row.online" type="info" size="small">离线</el-tag>
          <el-tag v-else-if="row.armed" type="warning" size="small">已解锁</el-tag>
          <el-tag v-else type="success" size="small">待命</el-tag>
        </template>
      </el-table-column>
      <el-table-column label="电池 / 信号" min-width="170">
        <template #default="{ row }">
          <template v-if="row.last_telemetry">
            <el-progress
              :percentage="Math.round(row.last_telemetry.battery_pct || 0)"
              :status="batteryStatus(row.last_telemetry.battery_pct)"
              :stroke-width="6"
              :show-text="false"
            />
            <div class="battery-line">
              <span>{{ Math.round(row.last_telemetry.battery_pct || 0) }}%</span>
              <span>{{ row.last_telemetry.link_quality || 0 }}% 信号</span>
            </div>
          </template>
          <span v-else class="muted">暂无遥测</span>
        </template>
      </el-table-column>
      <el-table-column label="摄像头" min-width="190" show-overflow-tooltip>
        <template #default="{ row }">
          <span v-if="row.camera_device_tags?.length" class="muted">
            {{ row.camera_device_tags.length }} 个：{{ row.camera_device_tags.join('、') }}
          </span>
          <span v-else class="muted">未关联</span>
        </template>
      </el-table-column>
      <el-table-column label="链路 / 标识" min-width="210">
        <template #default="{ row }">
          <div v-if="row.mavlink_addr" class="mono link-cell">{{ row.mavlink_addr }}</div>
          <div v-else class="muted">未分配端点</div>
          <div class="muted mono link-sub">
            sysid {{ row.mavlink_sysid || '—' }} · {{ row.last_telemetry?.unique_id || '无唯一标识' }}
          </div>
        </template>
      </el-table-column>
      <el-table-column label="操作" width="210" fixed="right">
        <template #default="{ row }">
          <el-button text type="primary" @click="view(row)">查看</el-button>
          <el-button text @click="openEditor(row)">编辑</el-button>
          <el-button text type="danger" @click="remove(row)">删除</el-button>
        </template>
      </el-table-column>
    </el-table>
    </DataCard>

    <template #footer>
      <PaginationBar
        v-model:page="currentPage"
        v-model:page-size="pageSize"
        :total="store.drones.length"
        show-sizes
      />
    </template>

    <AppDialog v-model="editorVisible" :title="editing ? '编辑无人机' : '新增无人机'" size="md">
      <el-form :model="form" label-width="96px">
        <el-form-item label="无人机标识">
          <el-input :model-value="form.drone_tag || '保存后自动生成'" disabled />
        </el-form-item>
        <el-form-item label="名称">
          <el-input v-model="form.name" placeholder="如：东区巡检机" />
        </el-form-item>
        <el-form-item label="机型">
          <el-input v-model="form.model" placeholder="如：M350 / S500" />
        </el-form-item>
        <el-form-item label="飞控类型">
          <el-select v-model="form.autopilot" style="width: 100%">
            <el-option label="自动识别" value="auto" />
            <el-option label="PX4" value="px4" />
            <el-option label="ArduPilot" value="ardupilot" />
          </el-select>
        </el-form-item>
        <el-form-item label="关联摄像头">
          <div class="camera-picker">
            <el-tag
              v-for="tag in form.camera_device_tags"
              :key="tag"
              closable
              size="small"
              @close="removeCameraTag(tag)"
            >{{ tag }}</el-tag>
            <el-button size="small" @click="openCameraDialog">关联设备</el-button>
          </div>
        </el-form-item>
        <el-divider content-position="left">机载链路身份</el-divider>
        <el-form-item label="归属 Adapter">
          <el-select
            v-model="form.adapter_id"
            filterable
            allow-create
            clearable
            default-first-option
            placeholder="选择或输入归属的 adapter"
            style="width: 100%"
          >
            <el-option
              v-for="opt in adapterStore.adapterOptions"
              :key="opt.value"
              :label="opt.label"
              :value="opt.value"
              :disabled="opt.disabled"
            >
              <span>{{ opt.label }}</span>
              <span v-if="opt.disabled" class="muted option-tag">已停用</span>
            </el-option>
          </el-select>
          <div v-if="!adapterStore.adapters.length" class="muted form-hint">
            还没有 adapter 配置：可在「接入适配器」页面登记，或直接输入标识由平台自动创建。
          </div>
        </el-form-item>
        <el-form-item label="唯一标识">
          <el-input v-model="form.unique_id" placeholder="飞控 AUTOPILOT_VERSION.uid，小写十六进制" />
        </el-form-item>
        <el-form-item label="飞控端点">
          <el-input v-model="form.mavlink_addr" placeholder="留空由平台按 adapter 端口段自动分配" />
        </el-form-item>
        <el-form-item label="协议版本">
          <el-select v-model="form.mavlink_version" style="width: 100%">
            <el-option label="MAVLink 2（可签名）" :value="2" />
            <el-option label="MAVLink 1（不能签名）" :value="1" />
          </el-select>
        </el-form-item>
        <el-form-item label="System ID">
          <el-input-number v-model="form.mavlink_sysid" :min="1" :max="255" style="width: 100%" />
        </el-form-item>
        <el-form-item label="Component ID">
          <el-input-number v-model="form.mavlink_compid" :min="1" :max="255" style="width: 100%" />
        </el-form-item>
        <el-form-item label="签名链路号">
          <el-input-number v-model="form.signing_link_id" :min="0" :max="2" style="width: 100%" />
          <div class="muted form-hint">MAVLink 2 签名链路号，两端必须一致；0 = 主链路。</div>
        </el-form-item>
        <el-form-item label="组件寻址">
          <div class="component-editor">
            <div v-for="(entry, idx) in componentRows" :key="idx" class="component-row">
              <el-input v-model="entry.role" placeholder="camera / gimbal" />
              <el-input-number v-model="entry.id" :min="1" :max="255" />
              <el-button link type="danger" @click="removeComponent(idx)">删除</el-button>
            </div>
            <el-button link type="primary" @click="addComponent">+ 添加组件</el-button>
            <div class="muted form-hint">
              按命令种类自动寻址：导航类→飞控，camera→相机，gimbal→云台；未配置的用 MAVLink 默认值。
              飞控组件请用上面的 Component ID，不要在此登记 autopilot。
            </div>
          </div>
        </el-form-item>
        <el-form-item label="签名密钥">
          <el-input
            v-model="form.signing_secret"
            type="password"
            show-password
            :placeholder="signingPlaceholder"
          />
          <div v-if="editingHasSecret" class="muted form-hint">
            已配置密钥；留空保持不变，输入新值则覆盖。
          </div>
        </el-form-item>
        <el-form-item label="放行未签名帧">
          <el-switch v-model="form.signing_allow_unsigned" />
        </el-form-item>
        <el-form-item label="备注">
          <el-input v-model="form.notes" type="textarea" :rows="2" />
        </el-form-item>
        <el-form-item label="启用">
          <el-switch v-model="form.enabled" />
        </el-form-item>
      </el-form>
      <template #footer>
        <el-button @click="editorVisible = false">取消</el-button>
        <el-button type="primary" @click="save">保存</el-button>
      </template>
    </AppDialog>

    <DroneCameraDialog
      v-model="cameraDialogVisible"
      :selected-tags="form.camera_device_tags"
      @update:selected-tags="onCameraTagsSelected"
    />
  </PageView>
</template>

<script setup>
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessageBox } from 'element-plus'
import { Plus, Refresh } from '@element-plus/icons-vue'
import { useDroneStore } from '../../stores/droneStore'
import { useAdapterStore } from '../../stores/adapterStore'
import { useToast } from '../../composables/useToast'
import DroneCameraDialog from '../../components/drone/DroneCameraDialog.vue'
import PageView from '../../components/common/PageView.vue'
import DataCard from '../../components/common/DataCard.vue'
import EmptyState from '../../components/common/EmptyState.vue'
import PaginationBar from '../../components/common/PaginationBar.vue'
import AppDialog from '../../components/common/AppDialog.vue'

const store = useDroneStore()
const adapterStore = useAdapterStore()
const router = useRouter()
const toast = useToast()
const editorVisible = ref(false)
const editing = ref(false)
const cameraDialogVisible = ref(false)
const editingHasSecret = ref(false)
const signingPlaceholder = computed(() =>
  editingHasSecret.value
    ? '已配置，留空保持原密钥'
    : 'MAVLink 2 签名密钥（32 字节 hex），留空表示该机不需要签名'
)
const originalCameraTags = ref([])

const emptyForm = () => ({
  name: '',
  model: '',
  autopilot: 'auto',
  drone_tag: '',
  video_stream: '',
  camera_device_tags: [],
  notes: '',
  enabled: true,
  adapter_id: '',
  unique_id: '',
  mavlink_addr: '',
  mavlink_version: 2,
  mavlink_sysid: 1,
  mavlink_compid: 1,
  signing_link_id: 0,
  signing_secret: '',
  signing_allow_unsigned: true,
})

const form = reactive(emptyForm())
// 组件寻址表：角色 → 组件 id，编辑时与 form 分开维护，保存时再合成。
const componentRows = ref([])

const armedCount = computed(() =>
  store.drones.filter(d => d.last_telemetry?.armed).length
)

const currentPage = ref(1)
const pageSize = ref(20)
const pagedDrones = computed(() => {
  const start = (currentPage.value - 1) * pageSize.value
  return store.drones.slice(start, start + pageSize.value)
})

watch(
  () => store.drones.length,
  (len) => {
    const maxPage = Math.max(1, Math.ceil(len / pageSize.value))
    if (currentPage.value > maxPage) currentPage.value = maxPage
  },
)

function batteryStatus(pct) {
  if (pct <= 20) return 'exception'
  if (pct <= 40) return 'warning'
  return 'success'
}

async function refresh() {
  await Promise.all([
    store.fetchDrones(),
    store.fetchRoutes(),
    store.fetchFences(),
    adapterStore.fetchAdapters(true),
  ])
}

function openEditor(row = null) {
  editing.value = !!row
  Object.assign(form, emptyForm(), row ? { ...row } : {})
  form.autopilot = row?.autopilot || 'auto'
  form.mavlink_version = row?.mavlink_version || 2
  editingHasSecret.value = !!row?.has_signing_secret
  componentRows.value = Object.entries(row?.mavlink_components || {}).map(
    ([role, id]) => ({ role, id })
  )
  form.camera_device_tags = [...(row?.camera_device_tags || [])]
  originalCameraTags.value = [...form.camera_device_tags]
  editorVisible.value = true
}

function openCameraDialog() {
  cameraDialogVisible.value = true
}

function onCameraTagsSelected(tags) {
  form.camera_device_tags = [...tags]
}

function removeCameraTag(tag) {
  form.camera_device_tags = form.camera_device_tags.filter(t => t !== tag)
}

function addComponent() {
  componentRows.value.push({ role: '', id: 100 })
}

function removeComponent(idx) {
  componentRows.value.splice(idx, 1)
}

function collectComponents() {
  const components = {}
  for (const entry of componentRows.value) {
    const role = (entry.role || '').trim().toLowerCase()
    if (!role) continue
    if (role === 'autopilot') {
      toast.warning('飞控组件请用 Component ID 配置，不能登记为 autopilot')
      return null
    }
    if (!(entry.id >= 1 && entry.id <= 255)) {
      toast.warning(`组件 ${role} 的 id 必须在 1..255 之间`)
      return null
    }
    components[role] = entry.id
  }
  return components
}

async function save() {
  if (form.unique_id.trim() && !/^[0-9a-f]+$/.test(form.unique_id.trim())) {
    toast.warning('唯一标识必须是十六进制字符串')
    return
  }
  if (form.mavlink_version === 1 && form.signing_secret.trim()) {
    toast.warning('MAVLink 1 没有签名字段，不能配置签名密钥')
    return
  }
  const components = collectComponents()
  if (components === null) return
  try {
    const saved = await store.saveDrone({ ...form, mavlink_components: components })
    await syncCameras(saved)
    editorVisible.value = false
    if (!form.mavlink_addr.trim() && saved?.mavlink_addr) {
      toast.success(
        `已分配飞控端点 ${saved.mavlink_addr}（系统号 ${saved.mavlink_sysid}）`
      )
      return
    }
    const adapterId = (form.adapter_id || '').trim()
    if (!adapterId) {
      toast.success('无人机档案已保存')
    } else if (adapterStore.allAdapters.find((a) => a.adapter_id === adapterId)?.online) {
      toast.success(`配置已保存并下发至 adapter ${adapterId}`)
    } else {
      toast.warning(`配置已保存，adapter ${adapterId} 未连接，连接后生效`)
    }
  } catch (e) {
  }
}

async function syncCameras(saved) {
  const droneTag = saved?.drone_tag || ''
  if (!droneTag) {
    if (form.camera_device_tags.length > 0) {
      toast.warning('后端未返回 drone_tag，摄像头关联未保存')
    }
    return
  }
  const original = originalCameraTags.value
  const next = form.camera_device_tags
  for (const tag of next.filter(t => !original.includes(t))) {
    await store.addDroneCamera(droneTag, tag)
  }
  for (const tag of original.filter(t => !next.includes(t))) {
    await store.removeDroneCamera(droneTag, tag)
  }
  await store.fetchDrones()
}

function view(row) {
  router.push({ path: '/drone/live', query: { device: row.drone_tag } })
}

async function remove(row) {
  await ElMessageBox.confirm(
    `删除无人机档案「${row.name || row.drone_tag}」？其航线也会一并删除。`,
    '删除确认',
    { type: 'warning', confirmButtonText: '删除', cancelButtonText: '取消' }
  )
  await store.removeDrone(row.drone_tag)
}

onMounted(refresh)
</script>

<style scoped>
.camera-picker {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.stat-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
}
.stat-card {
  padding: 14px 16px;
  border: 1px solid var(--border);
  border-radius: 0;
  background: var(--bg-surface);
}
.stat-label {
  font-size: 12px;
  color: var(--text-muted);
}
.stat-value {
  margin-top: 6px;
  font-size: 26px;
  font-weight: 700;
  font-family: var(--font-mono);
}
.stat-value.online { color: #22c55e; }
.stat-value.warn { color: #f97316; }
  .drone-table {
    width: 100%;
  }
.drone-name-cell {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.drone-name-main {
  min-width: 0;
}
.drone-name {
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.drone-id {
  font-size: 11px;
  color: var(--text-muted);
  font-family: var(--font-mono);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.link-sub {
  margin-top: 2px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mono {
  font-family: var(--font-mono);
}
.fc-cell {
  display: flex;
  flex-direction: column;
  gap: 4px;
  align-items: flex-start;
}
.mode-text {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--text-secondary);
}
.battery-line {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
  color: var(--text-muted);
  margin-top: 3px;
}
.muted {
  color: var(--text-muted);
  font-size: 12px;
}
.form-hint {
  margin-top: 4px;
  line-height: 1.5;
}
.option-tag {
  float: right;
}
.component-editor {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.component-row {
  display: flex;
  align-items: center;
  gap: 6px;
}
.component-row .el-input {
  flex: 1;
}
.component-row .el-input-number {
  width: 120px;
}
.link-cell {
  font-size: 12px;
  word-break: break-all;
}
@media (max-width: 1100px) {
  .stat-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}
</style>
