import { apiClient } from './client'
import type {
  BlobContent,
  ChangelogList,
  DocGenerateResult,
  DocStatus,
  FeatureApproveResult,
  FeatureDiff,
  FeatureEditResult,
  FeatureTree,
  MrCommits,
  MrList,
} from './types'

export async function listMrs(featureRepoId: string): Promise<MrList> {
  return (await apiClient.get<MrList>(`/features/${featureRepoId}/mrs`)).data
}

export async function getTree(featureRepoId: string, mr?: string): Promise<FeatureTree> {
  const query = mr === undefined || mr === '' ? '' : `?mr=${encodeURIComponent(mr)}`
  return (await apiClient.get<FeatureTree>(`/features/${featureRepoId}/tree${query}`)).data
}

export async function getBlob(
  featureRepoId: string,
  path: string,
  mr?: string,
): Promise<BlobContent> {
  const mrQuery = mr === undefined || mr === '' ? '' : `&mr=${encodeURIComponent(mr)}`
  return (
    await apiClient.get<BlobContent>(
      `/features/${featureRepoId}/blob?path=${encodeURIComponent(path)}${mrQuery}`,
    )
  ).data
}

/** 保存单个文件到 mr 分支；内容相同为 noop，expected_tip 防止覆盖并发刷新 */
export async function saveBlob(
  featureRepoId: string,
  path: string,
  mr: string,
  body: { content: string; author?: string; expected_tip?: string },
): Promise<FeatureEditResult> {
  const query = `path=${encodeURIComponent(path)}&mr=${encodeURIComponent(mr)}`
  return (
    await apiClient.put<FeatureEditResult>(`/features/${featureRepoId}/blob?${query}`, body)
  ).data
}

export async function getMrDiff(featureRepoId: string, name: string): Promise<FeatureDiff> {
  return (
    await apiClient.get<FeatureDiff>(`/features/${featureRepoId}/${encodeURIComponent(name)}/diff`)
  ).data
}

export async function getMrCommits(featureRepoId: string, name: string): Promise<MrCommits> {
  return (
    await apiClient.get<MrCommits>(
      `/features/${featureRepoId}/${encodeURIComponent(name)}/commits`,
    )
  ).data
}

export async function approveMr(
  featureRepoId: string,
  name: string,
  body: { reviewer: string; note?: string; expected_tip?: string },
): Promise<FeatureApproveResult> {
  return (
    await apiClient.post<FeatureApproveResult>(
      `/features/${featureRepoId}/${encodeURIComponent(name)}/approve`,
      body,
    )
  ).data
}

export async function listChangelog(featureRepoId: string): Promise<ChangelogList> {
  return (await apiClient.get<ChangelogList>(`/features/${featureRepoId}/changelog`)).data
}

/** 触发仓库理解文档生成；进度走 WS doc_* 事件，status 接口轮询兜底 */
export async function generateDocs(featureRepoId: string): Promise<DocGenerateResult> {
  return (await apiClient.post<DocGenerateResult>(`/features/${featureRepoId}/generate`, {})).data
}

export async function getDocStatus(featureRepoId: string): Promise<DocStatus> {
  return (
    await apiClient.get<{ repo_id: string; status: DocStatus }>(
      `/features/${featureRepoId}/generate`,
    )
  ).data.status
}
