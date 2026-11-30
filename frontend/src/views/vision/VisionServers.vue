<template>
  <PageView title="视觉服务器状态">
    <template #toolbar>
      <el-button :icon="Refresh" :loading="loading" @click="fetchNodes">刷新</el-button>
      <el-button :icon="RefreshRight" :loading="checking === node.node_id" v-for="node in nodes" :key="node.node_id" @click="check(node)">
        检测 {{ node.node_id }}
      </el-button>
    </template>

    <EmptyState v-if="nodes.length === 0 && !loading" title="暂无已注册的视觉服务器" />
    <DataCard v-else>
      <el-table :data="nodes" border stripe size="small" v-loading="loading" :row-class-name="nodeRowClass">
        <el-table-column label="状态" width="90">
          <template #default="{ row }">
            <StatusDot :status="row.state === 'online' ? 'online' : 'offline'" />
          </template>
        </el-table-column>
        <el-table-column label="节点 ID" prop="node_id" width="140" show-overflow-tooltip />
        <el-table-column label="Base URL" prop="base_url" min-width="200" show-overflow-tooltip />
        <el-table-column label="容量" prop="capacity" width="80" />
        <el-table-column label="引擎" min-width="160">
          <template #default="{ row }">{{ (row.engines || []).join(', ') }}</template>
        </el-table-column>
        <el-table-column label="模型" min-width="160">
          <template #default="{ row }">{{ (row.models || []).join(', ') }}</template>
        </el-table-column>
        <el-table-column label="能力" min-width="160">
          <template #default="{ row }">{{ (row.capabilities || []).join(', ') }}</template>
        </el-table-column>
        <el-table-column label="最后心跳" width="170">
          <template #default="{ row }">{{ formatDate(row.last_heartbeat) }}</template>
        </el-table-column>
      </el-table>
    </DataCard>
  </PageView>
</template>

<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { Refresh, RefreshRight } from '@element-plus/icons-vue'
import { useVisionStore } from '../../stores/visionStore'
import { useToast } from '../../composables/useToast'
import PageView from '../../components/common/PageView.vue'
import DataCard from '../../components/common/DataCard.vue'
import EmptyState from '../../components/common/EmptyState.vue'
import StatusDot from '../../components/common/StatusDot.vue'

const store = useVisionStore()
const toast = useToast()
const nodes = computed(() => store.nodes)
const loading = computed(() => store.loading)
const checking = ref('')

async function fetchNodes() {
  try { await store.fetchNodes() } catch (e) { toast.error('获取视觉服务器失败: ' + e.message) }
}

async function check(node) {
  checking.value = node.node_id
  try {
    const data = await store.checkHealth(node.node_id)
    toast.success(`${node.node_id}: ${JSON.stringify(data)}`)
  } catch (e) {
    toast.error(`${node.node_id} 不可达: ${e.message}`)
  } finally {
    checking.value = ''
  }
}

function nodeRowClass() {
  return 'vision-node-card'
}

function formatDate(value) {
  return value ? new Date(value).toLocaleString('zh-CN', { hour12: false }) : '-'
}

let timer = null
onMounted(async () => {
  await fetchNodes()
  timer = setInterval(fetchNodes, 30000)
})
onUnmounted(() => { if (timer) clearInterval(timer) })
</script>
