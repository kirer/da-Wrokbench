import fs from 'node:fs'
import path from 'node:path'
import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { httpError } from './util.js'
import { baseDirFor, localUser, refreshLocal } from './local.js'
import { folderPathFor } from './state.js'
import { serverAs } from './server.js'
import { codeBrowserDenied } from './ops.js'

const execFileAsync = promisify(execFile)

export function cleanDevText(value, max = 200) {
  return typeof value === 'string' ? value.trim().slice(0, max) : ''
}

export function validWorkspacePath(value) {
  const relative = cleanDevText(value, 500).replace(/\\/g, '/')
  if (relative === '' || relative.startsWith('/') || /^[A-Za-z]:/.test(relative)) return false
  const parts = relative.split('/')
  return parts.length <= 4 && parts.every(part => part !== '' && part !== '.' && part !== '..'
    && !/[\x00-\x1f\x7f]/.test(part) && !part.startsWith('.') && !codeBrowserDenied(part))
}

export async function resolveDevWorkspace(local, userId, state, requirement, task) {
  const relative = cleanDevText(task?.workspacePath, 500)
  if (!validWorkspacePath(relative)) throw httpError(400, '尚未配置有效的本地仓库路径')
  const baseDir = baseDirFor(local, userId)
  const folder = folderPathFor(localUser(local, userId), baseDir, state, requirement)
  if (folder === '') throw httpError(404, '需求目录不存在')
  const repo = path.resolve(folder, ...relative.split('/'))
  if (!repo.startsWith(`${path.resolve(folder)}${path.sep}`)) throw httpError(403, '仓库路径超出需求目录')
  let real
  try { real = fs.realpathSync(repo) } catch { throw httpError(404, '本地仓库目录不存在，请检查工作区配置') }
  const realFolder = fs.realpathSync(folder)
  if (!real.startsWith(`${realFolder}${path.sep}`)) throw httpError(403, '仓库路径超出需求目录')
  return { repo, real, relative }
}

async function git(repo, args) {
  try {
    const { stdout } = await execFileAsync('git', args, {
      cwd: repo, timeout: 10_000, maxBuffer: 1024 * 1024,
      env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_OPTIONAL_LOCKS: '0' },
    })
    return stdout
  } catch (reason) {
    if (reason?.killed) throw httpError(504, 'Git 命令执行超时')
    throw httpError(400, `Git 操作失败：${String(reason?.stderr || reason?.message || reason).trim().slice(0, 500)}`)
  }
}

export async function inspectDevWorkspace(local, userId, state, requirement, task) {
  const { repo, relative } = await resolveDevWorkspace(local, userId, state, requirement, task)
  const top = (await git(repo, ['rev-parse', '--show-toplevel'])).trim()
  if (path.resolve(top) !== path.resolve(repo)) throw httpError(400, '请选择 Git 仓库根目录，而不是子目录')
  const branch = (await git(repo, ['branch', '--show-current'])).trim()
  const porcelain = (await git(repo, ['status', '--porcelain=v1', '--untracked-files=normal'])).trim()
  const changes = porcelain === '' ? [] : porcelain.split(/\r?\n/).slice(0, 500).map(line => ({ status: line.slice(0, 2), path: line.slice(3) }))
  return {
    workspacePath: relative, branch, changes, changedFiles: changes.length,
    localPath: repo, workspaceInitializedAt: task?.workspaceInitializedAt ?? null,
  }
}

export async function setupDevWorkspace(local, actorId, requirement, platformId, workspacePath, branch) {
  const state = await serverAs(actorId, '/state')
  const fresh = (state.requirements || []).find(item => item.id === requirement.id)
  if (!fresh) throw httpError(404, '需求不存在')
  const task = (fresh.devTasks || []).find(item => item.platformId === platformId)
  if (!task) throw httpError(404, '开发任务不存在')
  const relative = cleanDevText(workspacePath, 500).replace(/\\/g, '/')
  await inspectDevWorkspace(local, actorId, state, fresh, { ...task, workspacePath: relative })
  return serverAs(actorId, `/requirements/${encodeURIComponent(fresh.id)}/dev-workspace`, 'POST', {
    platformId, workspacePath: relative,
    branch: branch === undefined ? undefined : cleanDevText(branch, 200),
  })
}

export async function devWorkspaceForExec(local, actorId, requirement, platformId) {
  const state = await serverAs(actorId, '/state')
  const fresh = (state.requirements || []).find(item => item.id === requirement.id)
  const task = (fresh?.devTasks || []).find(item => item.platformId === platformId)
  if (!fresh || !task) throw httpError(404, '开发任务不存在')
  return { state, requirement: fresh, task, workspace: await inspectDevWorkspace(local, actorId, state, fresh, task) }
}

export async function recordDevSelfTests(actorId, requirement, platformId, tests) {
  return serverAs(actorId, `/requirements/${encodeURIComponent(requirement.id)}/dev-self-tests`, 'POST', { platformId, tests })
}

export async function setDevBlocker(actorId, requirement, platformId, reason) {
  return serverAs(actorId, `/requirements/${encodeURIComponent(requirement.id)}/dev-blocker`, 'POST', { platformId, reason })
}
