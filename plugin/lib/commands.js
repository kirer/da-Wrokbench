import { httpError } from './util.js'
import { serverAs } from './server.js'
import { findMappedRecord } from './state.js'
import { statusLabel, actionLabel, platformName, requirementSummaryLine } from './format.js'
import { actorIdFromExec, stateFor, requirementFolder, prepareDesignDelivery, submitRequirementNow, iterationFromState } from './ops.js'
import { activeWorkbenchRoles, onWorkbenchRoleChange, recordWorkbenchUserRole, roleCanUse, workbenchRolesForUser } from './skills.js'

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

export async function commandRequirementRef(local, actorId, agent, explicit) {
  const value = String(explicit ?? '').trim()
  if (value !== '') return value
  const dshSessionId = agent?.session?.id
  if (typeof dshSessionId !== 'string' || dshSessionId === '') {
    throw httpError(400, '请在已绑定需求的会话里调用，或给出需求编号')
  }
  const recordId = findMappedRecord(local, actorId, dshSessionId)
  if (recordId === null) {
    throw httpError(400, '当前会话还没有绑定需求，请给出需求编号')
  }
  const data = await serverAs(actorId, `/requirements/by-session/${encodeURIComponent(recordId)}`)
  if (!data.requirement) {
    throw httpError(404, '当前会话关联的需求不存在')
  }
  return data.requirement.id
}

// 斜杠命令也按身份隔离：每个身份只出现一个 *-now 直达命令，动作和同名
// 技能一一对应，但不经过模型。技能负责“帮我把事做了”，命令负责“立刻做”。
export const COMMANDS = [
  {
    name: 'req-now',
    roles: ['product'],
    description: '产品直达：submit 发布需求（固化当前原型版本）/ status 查看需求状态',
    hint: 'submit|status [需求编号]',
    async run(local, { agent, rawInput }) {
      const parts = String(rawInput || '').trim().split(/\s+/).filter(Boolean)
      const action = parts.shift() ?? ''
      const actorId = actorIdFromExec(local, { agent })
      if (action === 'submit') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        const result = await submitRequirementNow(local, actorId, state, requirement)
        const versions = result.requirement.prototypeVersions ?? []
        const version = versions.length > 0 ? `，原型已固化为 v${versions[versions.length - 1].version}` : ''
        return { kind: 'success', text: `已发布 ${result.requirement.code}「${result.requirement.title}」（v${result.requirement.versions.length}）${version}。设计、开发、测试可以各自认领了。` }
      }
      if (action === 'status') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        return { kind: 'success', text: commandStatusText(state, requirement) }
      }
      return { kind: 'error', text: '用法：/req-now submit|status [需求编号]' }
    },
  },
  {
    name: 'design-now',
    roles: ['design'],
    description: '设计直达：claim [人天] [结束日期] 认领 / deliver 交付 / status 查看状态',
    hint: 'claim [人天] [YYYY-MM-DD] | deliver | status [需求编号]',
    async run(local, { agent, rawInput }) {
      const parts = String(rawInput || '').trim().split(/\s+/).filter(Boolean)
      const action = parts.shift() ?? ''
      const actorId = actorIdFromExec(local, { agent })
      if (action === 'claim') {
        // 编号是可选的第一项：数字、日期和 clear 当作工期参数。
        let explicit = ''
        if (
          parts.length > 0
          && !/^\d+(?:\.\d+)?$/.test(parts[0])
          && !/^\d{4}-\d{2}-\d{2}$/.test(parts[0])
          && parts[0].toLowerCase() !== 'clear'
        ) {
          explicit = parts.shift()
        }
        const plan = commandPlanArgs(parts)
        const { requirement } = await commandStateAndRequirement(local, actorId, agent, explicit)
        const result = await serverAs(actorId, `/requirements/${encodeURIComponent(requirement.id)}/design-claim`, 'POST', plan)
        return { kind: 'success', text: `已认领 ${result.requirement.code} 的设计${commandPlanText(result.requirement.designEstimateDays, result.requirement.designPlannedStartDate, result.requirement.designPlannedEndDate)}。` }
      }
      if (action === 'deliver') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        const folder = requirementFolder(local, actorId, state, requirement)
        // 和交付工具走同一套：只传文件名不上传，别的角色在需求页看不到设计稿。
        const { files, upload, pendingArtifactIds } = await prepareDesignDelivery(
          local, actorId, state, requirement, folder, [],
        )
        const result = await serverAs(actorId, `/requirements/${encodeURIComponent(requirement.id)}/design-deliver`, 'POST', {
          files,
          artifactIds: [...new Set([...upload.artifactIds, ...pendingArtifactIds])],
        })
        const warning = upload.warnings.length > 0 ? ` ${upload.warnings.length} 个支持文件未能上传，预览可能缺少样式。` : ''
        return { kind: 'success', text: `已交付 ${result.requirement.code} 的设计（d${result.requirement.designVersions.length}）。${warning}` }
      }
      if (action === 'status') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        return { kind: 'success', text: commandStatusText(state, requirement) }
      }
      return { kind: 'error', text: '用法：/design-now claim [人天] [结束日期] | deliver | status [需求编号]' }
    },
  },
  {
    name: 'dev-now',
    roles: ['dev'],
    description: '开发直达：claim|start|finish|reopen 平台 [说明] / status 查看状态',
    hint: 'claim|start|finish|reopen 平台 [说明]',
    async run(local, { agent, rawInput }) {
      const parts = String(rawInput || '').trim().split(/\s+/).filter(Boolean)
      const action = parts.shift() ?? ''
      const actorId = actorIdFromExec(local, { agent })
      if (action === 'status') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        return { kind: 'success', text: commandStatusText(state, requirement) }
      }
      let explicit = ''
      if (parts.length > 0 && /^[A-Za-z]\d+-\d+$/.test(parts[0])) {
        explicit = parts.shift()
      }
      const platformId = parts.shift() ?? ''
      if (!['claim', 'start', 'finish', 'reopen'].includes(action) || platformId === '') {
        return { kind: 'error', text: '用法：/dev-now claim [需求编号] 平台 [人天] [结束日期] | start|finish|reopen [需求编号] 平台 [说明]' }
      }
      const ref = await commandRequirementRef(local, actorId, agent, explicit)
      const body = action === 'finish'
        ? { platformId, note: parts.join(' ') }
        : action === 'claim'
          ? { platformId, ...commandPlanArgs(parts) }
          : { platformId }
      const state = await stateFor(actorId)
      const result = await serverAs(actorId, `/requirements/${encodeURIComponent(ref)}/dev-${action}`, 'POST', body)
      const task = (result.requirement.devTasks ?? []).find(item => item.platformId === platformId)
      return {
        kind: 'success',
        text: `已${actionLabel(action)}：${result.requirement.code} 的 ${platformName(state, platformId)}，需求状态 ${statusLabel(result.requirement.status)}`
          + (action === 'claim' ? commandPlanText(task?.estimateDays, task?.plannedStartDate, task?.plannedEndDate) : '')
          + '。',
      }
    },
  },
  {
    name: 'test-now',
    roles: ['qa'],
    description: '测试直达：claim [人天] [结束日期] 认领 / start|pass|fail [说明] / status 查看状态',
    hint: 'claim [人天] [YYYY-MM-DD] | start|pass|fail [说明]',
    async run(local, { agent, rawInput }) {
      const parts = String(rawInput || '').trim().split(/\s+/).filter(Boolean)
      const action = parts.shift() ?? ''
      const actorId = actorIdFromExec(local, { agent })
      if (action === 'status') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        return { kind: 'success', text: commandStatusText(state, requirement) }
      }
      if (!['claim', 'start', 'pass', 'fail'].includes(action)) {
        return { kind: 'error', text: '用法：/test-now [需求编号] claim [人天] [结束日期] | start|pass|fail [需求编号] [说明]' }
      }
      let explicit = ''
      if (parts.length > 0 && /^[A-Za-z]\d+-\d+$/.test(parts[0])) {
        explicit = parts.shift()
      }
      const ref = await commandRequirementRef(local, actorId, agent, explicit)
      const result = await serverAs(actorId, `/requirements/${encodeURIComponent(ref)}/test-${action}`, 'POST',
        action === 'claim' ? commandPlanArgs(parts) : { note: parts.join(' ') })
      return {
        kind: 'success',
        text: `已${action === 'claim' ? '认领测试' : action === 'start' ? '开始测试' : actionLabel(action)}，${result.requirement.code} 当前状态 ${statusLabel(result.requirement.status)}`
          + (action === 'claim' ? commandPlanText(result.requirement.testEstimateDays, result.requirement.testPlannedStartDate, result.requirement.testPlannedEndDate) : '')
          + '。',
      }
    },
  },
  {
    name: 'lead-now',
    roles: ['lead'],
    description: '负责人直达：plan 改认领工期 / scope 调整范围 / release 冻结发布 / iteration 迭代概览 / status 查看状态',
    hint: 'plan design|dev|test [平台] 人天|结束日期|clear | scope|release|iteration|status ...',
    async run(local, { agent, rawInput }) {
      const parts = String(rawInput || '').trim().split(/\s+/).filter(Boolean)
      const action = parts.shift() ?? ''
      const actorId = actorIdFromExec(local, { agent })
      if (action === 'iteration') {
        const iterRef = parts.shift() ?? ''
        const state = await stateFor(actorId)
        const iteration = iterationFromState(state, iterRef)
        if (!iteration) return { kind: 'error', text: `找不到迭代「${iterRef}」` }
        const requirements = state.requirements.filter(item => item.iterationId === iteration.id)
        const inScope = requirements.filter(item => item.inScope).length
        const unclaimed = requirements.filter(item => item.status === 'published'
          && !item.designerId && (item.devTasks ?? []).length === 0 && !item.testerId).length
        return {
          kind: 'success',
          text: `迭代 ${iteration.code}「${iteration.name}」：需求 ${requirements.length} 个，本期 ${inScope} 个，无人认领 ${unclaimed} 个。\n`
            + [...requirements].sort((a, b) => a.code.localeCompare(b.code))
              .map(item => `- ${requirementSummaryLine(state, item)}`)
              .join('\n'),
        }
      }
      if (action === 'plan') {
        let explicit = ''
        if (parts.length > 0 && /^[A-Za-z]\d+-\d+$/.test(parts[0])) {
          explicit = parts.shift()
        }
        const kindText = parts.shift() ?? ''
        const kind = ['design', 'dev', 'test'].includes(kindText) ? kindText : ''
        if (kind === '') return { kind: 'error', text: '用法：/lead-now plan [需求编号] design|dev|test [平台] 人天|结束日期|clear' }
        const platformId = kind === 'dev' ? (parts.shift() ?? '') : ''
        if (kind === 'dev' && platformId === '') {
          return { kind: 'error', text: '用法：/lead-now plan [需求编号] dev 平台 人天|结束日期|clear' }
        }
        const clearEstimate = parts[0]?.toLowerCase() === 'clear'
        const plan = clearEstimate ? { clearEstimate: true } : commandPlanArgs(parts)
        if (!clearEstimate && plan.estimateDays == null && plan.endDate == null) {
          return { kind: 'error', text: '请给出人天、结束日期或 clear' }
        }
        const state = await stateFor(actorId)
        const ref = await commandRequirementRef(local, actorId, agent, explicit)
        const result = await serverAs(actorId, `/requirements/${encodeURIComponent(ref)}/work-plan`, 'POST', {
          kind, platformId: platformId === '' ? undefined : platformId, ...plan,
        })
        const saved = result.requirement
        const days = kind === 'design'
          ? saved.designEstimateDays
          : kind === 'test'
            ? saved.testEstimateDays
            : (saved.devTasks ?? []).find(task => task.platformId === platformId)?.estimateDays
        return { kind: 'success', text: `已更新 ${saved.code} 的${kind === 'design' ? '设计' : kind === 'test' ? '测试' : ` ${platformName(state, platformId)} 开发`}工期：${days != null ? `${days} 人天` : '待定'}。` }
      }
      if (action === 'scope') {
        let explicit = ''
        if (parts.length > 0 && !['in', 'out', '纳入', '移出'].includes(parts[0].toLowerCase())) explicit = parts.shift()
        const ref = await commandRequirementRef(local, actorId, agent, explicit)
        const scopeText = (parts.shift() ?? '').toLowerCase()
        const inScope = ['in', '纳入'].includes(scopeText)
          ? true
          : ['out', '移出'].includes(scopeText)
            ? false
            : null
        if (inScope === null) return { kind: 'error', text: '用法：/lead-now scope [需求编号] in|out [原因]' }
        const result = await serverAs(actorId, `/requirements/${encodeURIComponent(ref)}/scope`, 'POST', {
          inScope,
          reason: parts.join(' '),
        })
        return { kind: 'success', text: `已把 ${result.requirement.code} ${result.requirement.inScope ? '纳入本期范围' : '移出本期范围（暂缓）'}。` }
      }
      if (action === 'release') {
        let explicit = ''
        if (parts.length > 0 && /^[A-Za-z]\d+-\d+$/.test(parts[0])) {
          explicit = parts.shift()
        }
        const sub = parts.shift() ?? ''
        if (!['freeze', 'unfreeze', 'release', 'complete', 'cancel'].includes(sub)) {
          return { kind: 'error', text: '用法：/lead-now release [需求编号] freeze|unfreeze|release|complete|cancel [版本号]' }
        }
        const ref = await commandRequirementRef(local, actorId, agent, explicit)
        const result = await serverAs(actorId, `/requirements/${encodeURIComponent(ref)}/${sub}`, 'POST', {
          version: parts.join(' '),
        })
        return { kind: 'success', text: `已执行${actionLabel(sub)}，${result.requirement.code} 当前状态 ${statusLabel(result.requirement.status)}。` }
      }
      if (action === 'status') {
        const { state, requirement } = await commandStateAndRequirement(local, actorId, agent, parts.shift() ?? '')
        return { kind: 'success', text: commandStatusText(state, requirement) }
      }
      return { kind: 'error', text: '用法：/lead-now plan|scope|release|iteration|status ...' }
    },
  },
]

// 认领/改工期命令的尾巴：人天优先，其次是 YYYY-MM-DD 结束日期。
export function commandPlanArgs(parts) {
  const plan = {}
  for (const token of parts) {
    if (/^\d+(?:\.\d+)?$/.test(token)) plan.estimateDays = Number(token)
    else if (/^\d{4}-\d{2}-\d{2}$/.test(token)) plan.endDate = token
    else if (token.toLowerCase() === 'clear') plan.clearEstimate = true
    else throw httpError(400, `无法识别的工期参数「${token}」：请填数字（人天）、YYYY-MM-DD 日期或 clear`)
  }
  return plan
}

function commandPlanText(days, start, end) {
  return days != null ? `，预计 ${days} 人天（${start ?? '待定'} → ${end ?? '待定'}）` : '，工期待定'
}

export async function commandStateAndRequirement(local, actorId, agent, explicit) {
  const ref = await commandRequirementRef(local, actorId, agent, explicit)
  const state = await stateFor(actorId)
  const requirement = state.requirements.find(item => item.code.toLowerCase() === ref.toLowerCase() || item.id === ref)
  if (!requirement) throw httpError(404, `找不到需求「${ref}」`)
  return { state, requirement }
}

export function commandStatusText(state, requirement) {
  return `${requirementSummaryLine(state, requirement)}。\n`
    + `需求 v${requirement.versions.length}，原型版本 ${(requirement.prototypeVersions ?? []).length}，设计 d${requirement.designVersions.length}，`
    + `开发 ${requirement.devTasks.filter(task => task.status === 'done').length}/${requirement.devTasks.length}，`
    + `会话 ${requirement.sessions.length} 个。`
}

export async function authorizeCommandExecution(local, definition, invocation) {
  const actorId = actorIdFromExec(local, { agent: invocation?.agent })
  let actorRoles = workbenchRolesForUser(actorId)
  if (actorRoles.length === 0) {
    const state = await stateFor(actorId)
    if (state?.currentUser) {
      recordWorkbenchUserRole(state.currentUser)
      actorRoles = workbenchRolesForUser(actorId)
    }
  }
  if (!actorRoles.some(role => roleCanUse(role, definition.roles))) {
    throw httpError(403, `当前身份没有 /${definition.name}，请先切换到对应身份。`)
  }
  return actorId
}

export function registerCommands(ctx, local) {
  ctx.inject(['commands'], (sub) => {
    let disposers = []
    let registeredKey = null
    const sync = () => {
      const roles = activeWorkbenchRoles(local)
      const desired = COMMANDS.filter(definition => roles.some(role => roleCanUse(role, definition.roles)))
      const nextKey = desired.map(definition => definition.name).join(',')
      if (nextKey === registeredKey) return
      for (const dispose of disposers) {
        try { dispose() } catch { /* 已卸载 */ }
      }
      disposers = []
      registeredKey = nextKey
      for (const definition of desired) {
        try {
          disposers.push(sub.commands.register({
            name: definition.name,
            description: definition.description,
            input: { hint: definition.hint },
            handler: async (invocation) => {
              try {
                // 多用户并发下必须按会话真实绑定的用户角色鉴权，不读全局单例角色。
                await authorizeCommandExecution(local, definition, invocation)
                return await definition.run(local, invocation)
              } catch (reason) {
                return { kind: 'error', text: reason instanceof Error ? reason.message : String(reason) }
              }
            },
          }))
        } catch (reason) {
          ctx.logger?.warn?.(`[dsh-workbench] 注册命令 /${definition.name} 失败：${reason instanceof Error ? reason.message : String(reason)}`)
        }
      }
    }
    sync()
    const offRoleChange = onWorkbenchRoleChange(sync)
    if (typeof sub.effect === 'function') {
      sub.effect(() => () => {
        offRoleChange()
        for (const dispose of disposers) {
          try { dispose() } catch { /* 已卸载 */ }
        }
        disposers = []
        registeredKey = null
      }, 'dsh-workbench: 身份变化时切换斜杠命令')
    }
  })
}
