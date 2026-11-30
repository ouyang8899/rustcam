<template>
  <PageView title="视觉告警">
    <template #toolbar>
      <el-button :icon="Refresh" :loading="loading" @click="fetchAll">刷新</el-button>
      <el-checkbox v-model="onlyUnprocessed" @change="fetchAll">仅未处理</el-checkbox>
    </template>

    <EmptyState v-if="alarms.length === 0 && !loading" title="暂无视觉告警" />
    <DataCard v-else>
      <el-table :data="alarms" border stripe size="small" v-loading="loading">
        <el-table-column label="状态" width="100">
          <template #default="{ row }">
            <el-tag :type="row.processed ? 'info' : 'danger'" size="small">
              {{ row.processed ? '已处理' : '未处理' }}
            </el-tag>
          </template>
        </el-table-column>
        <el-table-column label="事件类型" prop="alarm_type" width="160" show-overflow-tooltip />
        <el-table-column label="设备标签" prop="device_tag" width="160" show-overflow-tooltip />
        <el-table-column label="通道标签" prop="channel_tag" width="160" show-overflow-tooltip />
        <el-table-column label="描述" prop="description" min-width="200" show-overflow-tooltip />
        <el-table-column label="时间" width="170">
          <template #default="{ row }">{{ formatDate(row.alarm_time) }}</template>
        </el-table-column>
        <el-table-column label="操作" width="120">
          <template #default="{ row }">
            <el-button v-if="!row.processed" size="small" type="success" plain @click="mark(row, true)">标记已处理</el-button>
            <el-button v-else size="small" type="info" plain @click="mark(row, false)">取消处理</el-button>
          </template>
        </el-table-column>
      </el-table>
    </DataCard>
  </PageView>
</template>

<script setup>
import { computed, onMounted, ref } from 'vue'
import { Refresh } from '@element-plus/icons-vue'
import { getAlarms, markAlarmProcessed } from '../../api/alarms'
import { useToast } from '../../composables/useToast'
import PageView from '../../components/common/PageView.vue'
import DataCard from '../../components/common/DataCard.vue'
import EmptyState from '../../components/common/EmptyState.vue'

const toast = useToast()
const all = ref([])
const loading = ref(false)
const onlyUnprocessed = ref(false)
const alarms = computed(() =>
  all.value
    .filter(a => (a.alarm_type || '').startsWith('vision_'))
    .filter(a => !onlyUnprocessed.value || !a.processed)
)

function formatDate(value) {
  return value ? new Date(value).toLocaleString('zh-CN', { hour12: false }) : '-'
}

async function fetchAll() {
  loading.value = true
  try {
    const res = await getAlarms({ page: 1, page_size: 100 })
    all.value = res.items || []
  } catch (e) {
    toast.error('获取告警失败: ' + e.message)
  } finally {
    loading.value = false
  }
}

async function mark(row, processed) {
  try {
    await markAlarmProcessed(row.id, processed)
    await fetchAll()
  } catch (e) {
    toast.error('更新失败: ' + e.message)
  }
}

onMounted(fetchAll)
</script>
