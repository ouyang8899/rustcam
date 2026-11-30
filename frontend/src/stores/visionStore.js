import { defineStore } from 'pinia'
import { ref } from 'vue'
import * as api from '../api/vision'

export const useVisionStore = defineStore('vision', () => {
  const nodes = ref([])
  const tasks = ref([])
  const loading = ref(false)
  const error = ref(null)
  const selectedNodeId = ref('')

  async function fetchNodes() {
    loading.value = true
    try {
      nodes.value = await api.getVisionNodes()
      if (!nodes.value.some(n => n.node_id === selectedNodeId.value)) {
        selectedNodeId.value = nodes.value[0]?.node_id || ''
      }
    } catch (e) {
      error.value = e.message
      throw e
    } finally {
      loading.value = false
    }
  }

  async function checkHealth(nodeId) {
    return api.getVisionHealth(nodeId)
  }

  async function fetchTasks(nodeId) {
    loading.value = true
    try {
      tasks.value = (await api.listVisionTasks(nodeId)).tasks || []
    } catch (e) {
      error.value = e.message
      throw e
    } finally {
      loading.value = false
    }
  }

  async function createTask(nodeId, data) {
    const created = await api.createVisionTask(nodeId, data)
    await fetchTasks(nodeId)
    return created
  }

  async function deleteTask(nodeId, taskId) {
    await api.deleteVisionTask(nodeId, taskId)
    tasks.value = tasks.value.filter(t => t.task_id !== taskId)
  }

  return {
    nodes, tasks, loading, error, selectedNodeId,
    fetchNodes, checkHealth, fetchTasks, createTask, deleteTask,
  }
})
