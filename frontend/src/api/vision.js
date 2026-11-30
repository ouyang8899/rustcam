import { request } from '../utils/request'

export async function getVisionNodes() {
  const res = await request.get('/vision/nodes')
  return res.data.nodes || []
}

export async function getVisionResults(params = {}) {
  const res = await request.get('/vision/results', { params })
  return res.data.results || []
}

export async function getVisionHealth(nodeId) {
  const res = await request.get(`/vision/servers/${encodeURIComponent(nodeId)}/health`)
  return res.data
}

export async function listVisionTasks(nodeId) {
  const res = await request.get(`/vision/servers/${encodeURIComponent(nodeId)}/tasks`)
  return res.data
}

export async function createVisionTask(nodeId, data) {
  const res = await request.post(`/vision/servers/${encodeURIComponent(nodeId)}/tasks`, data)
  return res.data
}

export async function deleteVisionTask(nodeId, taskId) {
  const res = await request.delete(
    `/vision/servers/${encodeURIComponent(nodeId)}/tasks/${encodeURIComponent(taskId)}`
  )
  return res.data
}
