<template>
  <PageView title="视觉分析记录">
    <template #toolbar>
      <el-button :icon="Refresh" :loading="loading" @click="fetchAll">刷新</el-button>
    </template>

    <FilterBar>
      <template #left>
        <el-input v-model="filters.device_tag" placeholder="设备标签" clearable style="width: 160px" @change="onFilter" @clear="onFilter" />
        <el-input v-model="filters.channel_tag" placeholder="通道标签" clearable style="width: 160px" @change="onFilter" @clear="onFilter" />
        <el-date-picker v-model="timeRange" type="datetimerange" range-separator="至" start-placeholder="开始时间" end-placeholder="结束时间" value-format="YYYY-MM-DDTHH:mm:ssZ" @change="onFilter" />
        <el-text type="info">共 {{ total }} 条</el-text>
      </template>
    </FilterBar>

    <DataCard>
      <el-table :data="results" border stripe size="small" v-loading="loading">
        <el-table-column type="expand">
          <template #default="{ row }">
            <pre class="result-detail">{{ JSON.stringify(row, null, 2) }}</pre>
          </template>
        </el-table-column>
        <el-table-column label="任务 ID" prop="task_id" width="160" show-overflow-tooltip />
        <el-table-column label="节点" prop="node_id" width="120" show-overflow-tooltip />
        <el-table-column label="设备" prop="device_tag" width="140" show-overflow-tooltip />
        <el-table-column label="通道" prop="channel_tag" width="140" show-overflow-tooltip />
        <el-table-column label="时间" prop="ts" width="170">
          <template #default="{ row }">{{ formatDate(row.ts) }}</template>
        </el-table-column>
        <el-table-column label="清晰度" width="100">
          <template #default="{ row }">{{ Number(row.metrics?.sharpness || 0).toFixed(1) }}</template>
        </el-table-column>
        <el-table-column label="检测数" width="90">
          <template #default="{ row }">{{ (row.detections || []).length }}</template>
        </el-table-column>
        <el-table-column label="事件数" width="90">
          <template #default="{ row }">{{ (row.events || []).length }}</template>
        </el-table-column>
      </el-table>
    </DataCard>

    <template #footer>
      <PaginationBar v-model:page="page" v-model:page-size="pageSize" :total="total" show-sizes @change="fetchAll" />
    </template>
  </PageView>
</template>

<script setup>
import { onMounted, reactive, ref } from 'vue'
import { Refresh } from '@element-plus/icons-vue'
import { getVisionResults } from '../../api/vision'
import { useToast } from '../../composables/useToast'
import PageView from '../../components/common/PageView.vue'
import FilterBar from '../../components/common/FilterBar.vue'
import DataCard from '../../components/common/DataCard.vue'
import PaginationBar from '../../components/common/PaginationBar.vue'

const toast = useToast()
const results = ref([])
const loading = ref(false)
const total = ref(0)
const page = ref(1)
const pageSize = ref(20)
const timeRange = ref([])
const filters = reactive({ device_tag: '', channel_tag: '' })

function formatDate(value) {
  return value ? new Date(value).toLocaleString('zh-CN', { hour12: false }) : '-'
}

async function fetchAll() {
  loading.value = true
  try {
    const params = {
      limit: pageSize.value,
      offset: (page.value - 1) * pageSize.value,
      device_tag: filters.device_tag || undefined,
      channel_tag: filters.channel_tag || undefined,
      start: timeRange.value?.[0] || undefined,
      end: timeRange.value?.[1] || undefined,
    }
    results.value = await getVisionResults(params)
    total.value = results.value.length
  } catch (e) {
    toast.error('获取分析记录失败: ' + e.message)
  } finally {
    loading.value = false
  }
}

function onFilter() {
  page.value = 1
  fetchAll()
}

onMounted(fetchAll)
</script>

<style scoped>
.result-detail { max-height: 320px; overflow: auto; margin: 0; font-size: 12px; }
</style>
