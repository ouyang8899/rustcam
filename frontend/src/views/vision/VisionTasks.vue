<template>
  <PageView title="视觉任务管理">
    <template #toolbar>
      <el-select v-model="selectedNodeId" class="task-tag-select" placeholder="选择视觉服务器" style="width: 220px" @change="reload">
        <el-option v-for="node in nodes" :key="node.node_id" :label="node.node_id" :value="node.node_id" />
      </el-select>
      <el-button v-if="canManage" type="primary" :icon="Plus" @click="openDialog">提交任务</el-button>
      <el-button :icon="Refresh" :loading="loading" @click="reload">刷新</el-button>
    </template>

    <EmptyState v-if="tasks.length === 0 && !loading" title="当前节点没有运行中的任务" />
    <DataCard v-else>
      <el-table :data="tasks" border stripe size="small" v-loading="loading">
        <el-table-column label="任务 ID" prop="task_id" width="180" show-overflow-tooltip />
        <el-table-column label="类型" prop="kind" width="100" />
        <el-table-column label="设备" width="160">
          <template #default="{ row }">{{ row.target?.device_tag }}</template>
        </el-table-column>
        <el-table-column label="通道" width="160">
          <template #default="{ row }">{{ row.target?.channel_tag }}</template>
        </el-table-column>
        <el-table-column label="引擎" prop="engine" width="140" />
        <el-table-column label="优先级" prop="priority" width="90" />
        <el-table-column v-if="canManage" label="操作" width="100">
          <template #default="{ row }">
            <el-button size="small" type="danger" plain @click="remove(row)">删除</el-button>
          </template>
        </el-table-column>
      </el-table>
    </DataCard>

    <AppDialog v-model="dialogVisible" title="提交视觉任务" size="lg">
      <el-form :model="form" label-width="100px">
        <el-form-item label="任务 ID"><el-input v-model="form.task_id" placeholder="如 task-001" /></el-form-item>
        <el-form-item label="类型">
          <el-select v-model="form.kind">
            <el-option label="实时 (live)" value="live" />
            <el-option label="录像文件 (file)" value="file" />
          </el-select>
        </el-form-item>
        <el-form-item label="设备标签"><el-input v-model="form.device_tag" /></el-form-item>
        <el-form-item label="通道标签"><el-input v-model="form.channel_tag" /></el-form-item>
        <el-form-item label="流/文件地址"><el-input v-model="form.source_url" placeholder="rtsp://... 或录像文件路径" /></el-form-item>
        <el-form-item label="引擎"><el-input v-model="form.engine" placeholder="opencv_onnx" /></el-form-item>
        <el-form-item label="采样 FPS"><el-input-number v-model="form.fps" :min="0.1" :max="30" :step="0.5" /></el-form-item>
        <el-form-item label="优先级"><el-input-number v-model="form.priority" :min="0" :max="100" /></el-form-item>
      </el-form>
      <template #footer>
        <el-button @click="dialogVisible = false">取消</el-button>
        <el-button type="primary" :loading="submitting" @click="submit">提交</el-button>
      </template>
    </AppDialog>
  </PageView>
</template>

<script setup>
import { computed, onMounted, reactive, ref } from 'vue'
import { Plus, Refresh } from '@element-plus/icons-vue'
import { ElMessageBox } from 'element-plus'
import { useVisionStore } from '../../stores/visionStore'
import { useAuthStore } from '../../stores/authStore'
import { useToast } from '../../composables/useToast'
import PageView from '../../components/common/PageView.vue'
import DataCard from '../../components/common/DataCard.vue'
import EmptyState from '../../components/common/EmptyState.vue'
import AppDialog from '../../components/common/AppDialog.vue'

const store = useVisionStore()
const auth = useAuthStore()
const toast = useToast()
const canManage = computed(() => auth.isAdmin || !!auth.currentUser?.is_super)
const nodes = computed(() => store.nodes)
const tasks = computed(() => store.tasks)
const loading = computed(() => store.loading)
const selectedNodeId = computed({ get: () => store.selectedNodeId, set: v => { store.selectedNodeId = v } })

const dialogVisible = ref(false)
const submitting = ref(false)
const form = reactive({
  task_id: '', kind: 'live', device_tag: '', channel_tag: '',
  source_url: '', engine: 'opencv_onnx', fps: 1.0, priority: 0,
})

async function reload() {
  if (!selectedNodeId.value) return
  try { await store.fetchTasks(selectedNodeId.value) } catch (e) { toast.error('获取任务失败: ' + e.message) }
}

function openDialog() {
  Object.assign(form, {
    task_id: '', kind: 'live', device_tag: '', channel_tag: '',
    source_url: '', engine: 'opencv_onnx', fps: 1.0, priority: 0,
  })
  dialogVisible.value = true
}

async function submit() {
  if (!form.task_id || !selectedNodeId.value) {
    toast.error('请填写任务 ID 并选择视觉服务器')
    return
  }
  submitting.value = true
  try {
    await store.createTask(selectedNodeId.value, {
      task_id: form.task_id,
      kind: form.kind,
      target: { device_tag: form.device_tag, channel_tag: form.channel_tag },
      source: form.kind === 'file'
        ? { type: 'file', file_url: form.source_url }
        : { type: 'live', rtsp_url: form.source_url },
      engine: form.engine,
      sampling: { fps: form.fps },
      priority: form.priority,
    })
    dialogVisible.value = false
    toast.success('任务已提交')
  } catch (e) {
    toast.error('提交失败: ' + e.message)
  } finally {
    submitting.value = false
  }
}

async function remove(row) {
  try {
    await ElMessageBox.confirm(`确定删除任务 "${row.task_id}" 吗？`, '确认删除', { type: 'warning' })
  } catch { return }
  try {
    await store.deleteTask(selectedNodeId.value, row.task_id)
    toast.success('任务已删除')
  } catch (e) {
    toast.error('删除失败: ' + e.message)
  }
}

onMounted(async () => {
  await store.fetchNodes()
  await reload()
})
</script>
