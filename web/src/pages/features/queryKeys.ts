/** 仓库理解页各查询的 key：集中定义，避免各组件散落裸字符串导致失效遗漏 */
export const FEATURE_QUERY_KEYS = ['feature-mrs', 'feature-tree', 'feature-blob'] as const

/** approve / 文档生成后还需额外刷新的历史类查询 */
export const FEATURE_HISTORY_QUERY_KEYS = [
  'feature-changelog',
  'feature-mr-commits',
  'feature-mr-diff',
] as const

export const featureKeys = {
  mrs: (featureRepoId: string) => ['feature-mrs', featureRepoId] as const,
  tree: (featureRepoId: string, mr: string | null) => ['feature-tree', featureRepoId, mr] as const,
  blob: (featureRepoId: string, mr: string | null, path: string | null) =>
    ['feature-blob', featureRepoId, mr, path] as const,
}
