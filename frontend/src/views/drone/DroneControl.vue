<!-- @ts-check -->
<template>
  <PageView title="控制权管理" subtitle="申请或抢占时设置租约时长，从当前时间开始计时">
    <template #toolbar>
      <el-button :loading="loading" :icon="Refresh" @click="refresh">刷新</el-button>
    </template>

    <FilterBar>
      <template #left>
        <el-select
          v-model="selectedId"
          placeholder="选择无人机"
          style="width: 220px"
          @change="onSelect"
        >
          <el-option
            v-for="d in store.drones"
            :key="d.drone_tag"
            :label="d.name || d.drone_tag"
            :value="d.drone_tag"
          />
        </el-select>
      </template>
    </FilterBar>

    <DataCard>
      <el-table :data="pagedRows" border stripe size="small">
        <el-table-column label="设备" min-width="200">
          <template #default="{ row }">
            <div class="device-name">{{ row.name || row.drone_tag }}</div>
            <div class="device-tag">{{ row.drone_tag }}</div>
          </template>
        </el-table-column>
        <el-table-column label="类型" prop="control_type" width="90" />
        <el-table-column label="持有人" prop="holder" min-width="120" />
        <el-table-column label="设备层排他" width="130">
          <template #default="{ row }">
            <el-tag v-if="row.device_exclusive" type="success" size="small">本平台独占</el-tag>
            <el-tooltip v-else :content="DEVICE_EXCLUSIVE_WARNING" placement="top">
              <el-tag type="danger" size="small">非独占</el-tag>
            </el-tooltip>
          </template>
        </el-table-column>
        <el-table-column label="优先级" prop="priority" width="90" />
        <el-table-column label="剩余租约(s)" prop="remain" width="110" />
        <el-table-column label="操作" width="300">
          <template #default="{ row }">
            <el-button
              size="small"
              type="primary"
              :disabled="!row.online || row.held"
              @click="openLease(row, 'acquire')"
            >
              申请
            </el-button>
            <el-button
              size="small"
              type="warning"
              :disabled="!row.held || row.granted"
              @click="openLease(row, 'preempt')"
            >
              抢占
            </el-button>
            <el-button
              size="small"
              :disabled="!row.granted"
              @click="release(row)"
            >
              释放
            </el-button>
            <el-button
              v-if="row.pending && row.granted"
              size="small"
              type="warning"
              @click="respond(row, 'yield')"
            >
              让出
            </el-button>
            <el-button
              v-if="row.pending && row.granted"
              size="small"
              @click="respond(row, 'reject')"
            >
              拒绝
            </el-button>
          </template>
        </el-table-column>
      </el-table>

      <EmptyState v-if="rows.length === 0" title="暂无设备" />
    </DataCard>

    <template #footer>
      <PaginationBar
        v-model:page-size="pageSize"
        :total="rows.length"
        :page="currentPage"
        show-sizes
        @update:page="currentPage = $event"
      />
    </template>

    <LeaseDialog
      v-model="leaseDialogVisible"
      v-model:allow-takeover="allowTakeover"
      :drone-tag="pendingRow?.drone_tag || ''"
      :drone-name="pendingRow?.name || ''"
      :title="pendingMode === 'preempt' ? '抢占控制权' : '申请控制权'"
      :confirm-text="pendingMode === 'preempt' ? '确认抢占' : '确认申请'"
      :default-seconds="leaseSeconds"
      @confirm="onLeaseConfirm"
    />
  </PageView>
</template>

<script setup>
// @ts-check
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { Refresh } from '@element-plus/icons-vue'
import { useDroneStore } from '../../stores/droneStore'
import { preemptControl, respondTakeover } from '../../api/drone'
import { DEFAULT_LEASE_SECONDS, DEVICE_EXCLUSIVE_WARNING } from '../../utils/droneLease'
import LeaseDialog from '../../components/drone/LeaseDialog.vue'
import { useToast } from '../../composables/useToast'
import PageView from '../../components/common/PageView.vue'
import DataCard from '../../components/common/DataCard.vue'
import FilterBar from '../../components/common/FilterBar.vue'
import PaginationBar from '../../components/common/PaginationBar.vue'
import EmptyState from '../../components/common/EmptyState.vue'

const toast = useToast()

const store = useDroneStore()
const selectedId = ref('')
const loading = ref(false)
const now = ref(Date.now())
const leaseSeconds = ref(DEFAULT_LEASE_SECONDS)
const leaseDialogVisible = ref(false)
const allowTakeover = ref(true)
/** @type {import('vue').Ref<any>} */
const pendingRow = ref(null)
/** @type {import('vue').Ref<'acquire' | 'preempt'>} */
const pendingMode = ref('acquire')

const rows = computed(() => {
  return store.drones.map((d) => {
    const control = store.getControl(d.drone_tag, 'flight')
    const remain = control?.held && control.expire_at_ms
      ? Math.max(0, Math.round((control.expire_at_ms - now.value) / 1000))
      : 0
    return {
      drone_tag: d.drone_tag,
      name: d.name || '',
      online: !!d.online,
      control_type: 'flight',
      holder: control?.holder || '—',
      priority: control?.priority ?? 0,
      remain,
      held: !!control?.held,
      granted: !!control?.granted,
      // 设备层排他状态：与平台层租约无关，独立呈现
      device_exclusive: control?.device_exclusive !== false,
      pending: control?.pending || null,
    }
  })
})

const currentPage = ref(1)
const pageSize = ref(20)
const pagedRows = computed(() => {
  const start = (currentPage.value - 1) * pageSize.value
  return rows.value.slice(start, start + pageSize.value)
})

let timer = null
let pollCount = 0
onMounted(() => {
  timer = setInterval(() => {
    now.value = Date.now()
    // 交接请求不会经 WebSocket 推送，持有者要靠轮询看到「让出/拒绝」按钮。
    pollCount += 1
    if (pollCount % 5 === 0) {
      pollControlStates()
    }
  }, 1000)
  refresh()
})
onUnmounted(() => {
  if (timer) clearInterval(timer)
})

async function pollControlStates() {
  for (const d of store.drones) {
    await store.fetchControl(d.drone_tag, 'flight')
  }
}

async function refresh() {
  loading.value = true
  try {
    await store.fetchDrones()
    for (const d of store.drones) {
      await store.fetchControl(d.drone_tag, 'flight')
    }
  } finally {
    loading.value = false
  }
}

async function onSelect(id) {
  await store.fetchControl(id, 'flight')
}

function openLease(row, mode) {
  pendingRow.value = row
  pendingMode.value = mode
  leaseDialogVisible.value = true
}

async function onLeaseConfirm(seconds) {
  const row = pendingRow.value
  if (!row) return
  leaseSeconds.value = seconds
  if (pendingMode.value === 'preempt') {
    const res = await preemptControl(row.drone_tag, 'flight', 20, seconds)
    if (!res?.granted) {
      toast.warning(res?.reason || '抢占失败（需要更高的优先级）')
    } else {
      toast.success(`已抢占（原持有人 ${res.preempted || '未知'}）`)
    }
    await store.fetchControl(row.drone_tag, 'flight')
    return
  }
  const res = await store.acquireControl(row.drone_tag, 'flight', 10, seconds, allowTakeover.value)
  if (!res?.granted) {
    toast.warning(res?.reason || '控制权被占用')
  } else {
    toast.success(`已获得控制权，${Math.round(seconds / 60)} 分钟后到期`)
  }
  await store.fetchControl(row.drone_tag, 'flight')
}

async function respond(row, decision) {
  const res = await respondTakeover(row.drone_tag, 'flight', decision)
  if (decision === 'yield') {
    if (res?.granted) {
      toast.success('已让出控制权')
    } else {
      toast.warning(res?.reason || '让出失败')
    }
  } else if (res?.reason === 'rejected') {
    toast.info('已拒绝交接请求')
  } else {
    toast.warning(res?.reason || '应答失败')
  }
  await store.fetchControl(row.drone_tag, 'flight')
}

async function release(row) {
  await store.releaseControl(row.drone_tag, 'flight')
}
</script>

<style scoped>
.device-name {
  font-weight: 500;
}
.device-tag {
  font-family: var(--font-mono);
  font-size: 11px;
  color: var(--text-muted);
}
</style>
