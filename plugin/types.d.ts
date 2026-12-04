// 前后端共享的数据契约（手写维护，与 server/src/models.rs 保持一致）。
// 供编辑器/后续接入 tsc --noEmit 使用；改 Rust 结构时同步改这里。
import type { REQUIREMENT_STATUSES, DESIGN_STATUSES, DEV_TASK_STATUSES } from './lib/enums.js'

export type RequirementStatus = (typeof REQUIREMENT_STATUSES)[number]
export type DesignStatus = (typeof DESIGN_STATUSES)[number]
export type DevTaskStatus = (typeof DEV_TASK_STATUSES)[number]

export interface UserOnboarding {
  activeRole?: string | null
  platformIds: string[]
  folderConfigured: boolean
  completedAt?: string | null
  topLevelFolder?: string | null
}

export interface User {
  id: string
  name: string
  roles: string[]
  platforms: string[]
  active: boolean
  activeRole?: string | null
  activePlatformIds?: string[]
  title?: string | null
  avatar?: string | null
  dingtalkUserid?: string | null
  dingtalkUnionid?: string | null
  mobile?: string | null
  onboarding?: UserOnboarding | null
  currentProjectId?: string | null
  currentIterationId?: string | null
}

export interface Project {
  id: string
  name: string
  description: string
  archived: boolean
  createdAt: string
  updatedAt: string
}

export interface PlatformGroup {
  id: string
  name: string
  order: number
  active: boolean
  supportsApiDoc?: boolean
}

export interface Platform {
  id: string
  groupId: string
  name: string
  shortName: string
  order: number
  active: boolean
  ownerId?: string | null
  gitlabProjectId?: string | null
  gitlabProjectPath?: string | null
}

export interface Iteration {
  id: string
  projectId?: string | null
  code: string
  shortCode: string
  name: string
  phase: string
  status: string
  startDate?: string | null
  endDate?: string | null
  ownerId: string
  archived: boolean
  closedAt?: string | null
  createdAt: string
}

export interface Version {
  version: number
  summary: string
  at: string
  by: string
}

export interface DesignVersion {
  version: number
  summary: string
  files: string[]
  artifactIds: string[]
  at: string
  by: string
}

export interface PrototypeVersionFile {
  name: string
  artifactId: string
}

export interface PrototypeVersion {
  version: number
  files: PrototypeVersionFile[]
  createdAt: string
  by: string
}

export interface RequirementDocument {
  summary: string
  acceptanceCriteria: string
  body: string
  updatedAt?: string | null
  updatedBy?: string | null
  version: number
}

export interface ArtifactMeta {
  id: string
  requirementId: string
  name: string
  contentType: string
  encoding: string
  size: number
  kind: string
  designVersion?: number | null
  createdAt: string
  createdBy: string
}

export interface ScopeChange {
  at: string
  by: string
  inScope: boolean
  reason: string
}

export interface SessionRecord {
  id: string
  type: string
  label: string
  createdAt: string
  createdBy: string
  archived?: boolean
  sessionId?: string | null
  own?: boolean
}

export interface DevSelfTest {
  id: string
  command: string
  status: 'passed' | 'failed' | 'skipped'
  output: string
  at: string
}

export interface DevWorkspaceStatus {
  workspacePath: string
  branch: string
  changes: Array<{ status: string; path: string }>
  changedFiles: number
  workspaceInitializedAt?: string | null
}

export interface DevTask {
  id: string
  platformId: string
  assigneeId?: string | null
  status: DevTaskStatus | string
  startedAt?: string | null
  finishedAt?: string | null
  claimedAt?: string | null
  estimateDays?: number | null
  plannedStartDate?: string | null
  plannedEndDate?: string | null
  actualDays?: number | null
  blockedReason?: string | null
  branch?: string | null
  workspacePath?: string | null
  workspaceInitializedAt?: string | null
  selfTests?: DevSelfTest[]
  handoffSummary?: string
  handoffAt?: string | null
  mrUrl?: string | null
  pipelineStatus?: string | null
  pipelineUrl?: string | null
  note: string
}

export interface TestRun {
  id: string
  status: string
  startedAt: string
  finishedAt?: string | null
  by: string
  note: string
  bugUrl?: string | null
}

export interface ReleaseInfo {
  version: string
  at: string
  by: string
}

export interface Requirement {
  id: string
  code: string
  title: string
  iterationId: string
  status: RequirementStatus | string
  designStatus: DesignStatus | string
  platformIds: string[]
  ownerId: string
  designerId?: string | null
  testerId?: string | null
  inScope: boolean
  versions: Version[]
  designVersions: DesignVersion[]
  scopeChanges: ScopeChange[]
  sessions: SessionRecord[]
  primarySessionId?: string | null
  plannedStartDate?: string | null
  plannedEndDate?: string | null
  publishedAt?: string | null
  designClaimedAt?: string | null
  designEstimateDays?: number | null
  designPlannedStartDate?: string | null
  designPlannedEndDate?: string | null
  testClaimedAt?: string | null
  testEstimateDays?: number | null
  testPlannedStartDate?: string | null
  testPlannedEndDate?: string | null
  designDeliveredAt?: string | null
  designUpdatedAt?: string | null
  devTasks: DevTask[]
  testRuns: TestRun[]
  release?: ReleaseInfo | null
  document: RequirementDocument
  artifacts: ArtifactMeta[]
  prototypeVersions: PrototypeVersion[]
  createError?: string | null
  createdAt: string
  updatedAt: string
}

export interface SkillVersion {
  version: number
  summary: string
  content: string
  at: string
  by: string
  decision?: string | null
  reviewedAt?: string | null
  reviewedBy?: string | null
  comment?: string | null
}

export interface Skill {
  id: string
  name: string
  description: string
  rolePacks: string[]
  scope: 'global' | 'personal' | string
  ownerId: string
  status: string
  usageCount: number
  disabledProjects: string[]
  versions: SkillVersion[]
}

export interface Notification {
  id: number
  userId: string
  at: string
  type: string
  requirementId?: string | null
  title: string
  body: string
  read: boolean
}

export interface Event {
  id: number
  at: string
  actorId?: string | null
  kind: string
  requirementId?: string | null
  iterationId?: string | null
  payload: unknown
}

export interface WorkbenchState {
  currentUser: User
  users: User[]
  platformGroups: PlatformGroup[]
  platforms: Platform[]
  projects: Project[]
  project?: Project | null
  currentProjectId?: string | null
  iterations: Iteration[]
  iteration?: Iteration | null
  requirements: Requirement[]
  notifications: Notification[]
  unreadNotificationCount: number
  revision: number
}
