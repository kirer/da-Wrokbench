import path from 'node:path'
import { httpError } from './util.js'
import { localUser, baseDirFor, listDesignFiles, listPrototypeFiles } from './local.js'
import { serverAs } from './server.js'
import { findMappedRecord } from './state.js'
import { platformNames, platformName, experienceQuery, experienceHint, formatExperience, statusLabel, designStatusLabel, devTaskStatusLabel, actionLabel, userName, testRunLabel, iterationStatusLabel, requirementSummaryLine } from './format.js'
import { actorIdFromExec, stateFor, requirementForExec, requirementFolder, ensureRequirementFolderFor, prepareDesignDelivery, submitRequirementNow, actionOnRequirement, iterationFromState } from './ops.js'
import { cleanDevText, devWorkspaceForExec, recordDevSelfTests, setDevBlocker, setupDevWorkspace } from './dev.js'

// ---------------------------------------------------------------------------
// Tool helpers
// ---------------------------------------------------------------------------

export function toolOutput(text) {
  return { text }
}

export function defineTool(name, description, parameters, execute) {
  return {
    name,
    description,
    parameters,
    output: {
      schema: {
        type: 'object',
        additionalProperties: false,
        properties: { text: { type: 'string' } },
        required: ['text'],
      },
      render: (_args, value) => [{ type: 'text', text: String(value.text ?? '') }],
    },
    execute,
  }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

export function registerTools(ctx, local) {
  ctx.inject(['tools'], (sub) => {
    sub.tools.register(defineTool(
      'workbench_submit_requirement',
      '发布研发工作台中的需求：把当前需求文档和原型固化成新版本并直接发布。发布时不指定涉及端，也不指派任何人；发布后设计、开发、测试各自按身份认领自己的卡片。已发布的需求再次发布会生成 v2、v3…，已有认领不变。参数 requirement 可省略：当前会话已绑定需求时自动取会话对应的需求。仅在用户明确要求发布需求时调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号，例如 S11-008；省略则取当前会话绑定的需求' },
          summary: { type: 'string', description: '本次发布摘要' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { state, requirement } = await requirementForExec(local, actorId, args, exec)
        const result = await submitRequirementNow(local, actorId, state, requirement, args?.summary)
        const saved = result.requirement
        const prototypeVersions = saved.prototypeVersions ?? []
        const frozen = prototypeVersions.length > 0
          ? `，原型固化为 v${prototypeVersions[prototypeVersions.length - 1].version}`
          : ''
        return toolOutput(
          `已发布 ${saved.code}「${saved.title}」，当前状态：${statusLabel(saved.status)}（v${saved.versions.length}${frozen}）。`
          + '发布后不再评审，也不预设涉及端和人员：设计、各端开发、测试自行认领，认领时可填预计工期（可留空待定）。',
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_experience',
      '查询团队经验：根据一段需求描述找出相似的历史需求、它们涉及的端和参与人，并汇总每个人的项目/需求经历、平台经验和当前未完成开发任务数。用来推荐涉及端和合适的人。参数 requirement 可省略：当前会话已绑定需求时自动取；query 可省略，默认用需求标题和文档。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          query: { type: 'string', description: '用来找相似需求的一段描述；省略时用需求标题+文档' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const explicit = typeof args?.requirement === 'string' && args.requirement.trim() !== ''
        let query = typeof args?.query === 'string' ? args.query.trim() : ''
        let requirement = null
        if (explicit || query === '') {
          const resolved = await requirementForExec(local, actorId, args, exec)
          requirement = resolved.requirement
          if (query === '') query = experienceQuery(requirement)
        }
        const data = await serverAs(actorId, '/experience', 'POST', {
          query,
          exclude: requirement?.id ?? undefined,
          limit: 5,
        })
        return toolOutput(formatExperience(data, requirement))
      },
    ))

    sub.tools.register(defineTool(
      'workbench_update_document',
      '更新研发工作台需求的活文档（摘要、正文、验收标准）。仅在用户明确要求编写或更新需求文档时调用。参数 requirement 可省略：当前会话已绑定需求时自动取会话对应的需求。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          summary: { type: 'string', description: '需求摘要' },
          body: { type: 'string', description: '需求正文：背景、目标、范围、用户故事、交互流程、数据/接口说明等' },
          acceptanceCriteria: { type: 'string', description: '验收标准，建议逐条编号' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const payload = {}
        if (typeof args?.summary === 'string') payload.summary = args.summary
        if (typeof args?.body === 'string') payload.body = args.body
        if (typeof args?.acceptanceCriteria === 'string') payload.acceptanceCriteria = args.acceptanceCriteria
        if (Object.keys(payload).length === 0) {
          throw httpError(400, '请至少提供摘要、正文或验收标准之一')
        }
        const result = await actionOnRequirement(local, actorId, args, exec, 'document', payload)
        return toolOutput(`已更新 ${result.requirement.code}「${result.requirement.title}」的需求文档（v${result.requirement.document.version}）。`)
      },
    ))

    sub.tools.register(defineTool(
      'workbench_claim_design',
      '认领研发工作台中的设计任务，把设计状态改为设计中并记录当前设计人员。认领时可以填预计工期（人天）或预计结束日期，留空表示待定、之后还能再改。参数 requirement 可省略：当前会话已绑定需求时自动取会话对应的需求。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          estimateDays: { type: 'number', minimum: 0.1, maximum: 365, description: '预计工期（人天），可留空' },
          endDate: { type: 'string', pattern: '^\\d{4}-\\d{2}-\\d{2}$', description: '预计结束日期 YYYY-MM-DD；和 estimateDays 同时给时以人天为准' },
          clearEstimate: { type: 'boolean', description: '清空已填工期，改为待定' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const result = await actionOnRequirement(local, actorId, args, exec, 'design-claim', {
          estimateDays: args?.estimateDays,
          endDate: args?.endDate,
          clearEstimate: args?.clearEstimate === true,
        })
        const saved = result.requirement
        const plan = saved.designEstimateDays != null
          ? `预计 ${saved.designEstimateDays} 人天，计划 ${saved.designPlannedStartDate ?? '待定'} → ${saved.designPlannedEndDate ?? '待定'}`
          : '工期待定（之后可再补）'
        return toolOutput(`已认领 ${saved.code}「${saved.title}」的设计，${plan}。`)
      },
    ))

    sub.tools.register(defineTool(
      'workbench_update_work_plan',
      '修改已认领的设计、某端开发或测试的预计工期：填人天为主，也可以只给结束日期由系统反推工期；clearEstimate=true 清空改回待定。只有认领人或负责人可以改。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          kind: { type: 'string', enum: ['design', 'dev', 'test'], description: '改哪一类认领的工期' },
          platformId: { type: 'string', description: 'kind=dev 时必填的平台 id' },
          estimateDays: { type: 'number', minimum: 0.1, maximum: 365, description: '预计工期（人天）' },
          endDate: { type: 'string', pattern: '^\\d{4}-\\d{2}-\\d{2}$', description: '预计结束日期 YYYY-MM-DD；和 estimateDays 同时给时以人天为准' },
          clearEstimate: { type: 'boolean', description: '清空工期，改为待定' },
        },
        required: ['kind'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const state = args?.kind === 'dev' ? await stateFor(actorId) : null
        const result = await actionOnRequirement(local, actorId, args, exec, 'work-plan', {
          kind: args?.kind,
          platformId: args?.platformId,
          estimateDays: args?.estimateDays,
          endDate: args?.endDate,
          clearEstimate: args?.clearEstimate === true,
        })
        const saved = result.requirement
        const days = args?.kind === 'design'
          ? saved.designEstimateDays
          : args?.kind === 'test'
            ? saved.testEstimateDays
            : (saved.devTasks ?? []).find(task => task.platformId === args?.platformId)?.estimateDays
        return toolOutput(
          `已更新 ${saved.code} 的${args?.kind === 'design' ? '设计' : args?.kind === 'test' ? '测试' : ` ${platformName(state, args?.platformId)} 开发`}工期：`
          + (days != null ? `${days} 人天。` : '待定。'),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_requirement_status',
      '查询研发工作台中一个需求的完整状态：需求/设计状态、范围、各角色认领与计划工期、各平台开发任务、测试与上线。参数 requirement 可省略：当前会话已绑定需求时自动取会话对应的需求。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { state, requirement } = await requirementForExec(local, actorId, args, exec)
        const planOf = (days, start, end) => days != null
          ? `${days} 人天（${start ?? '待定'} → ${end ?? '待定'}）`
          : '待定'
        const claimed = (requirement.devTasks || []).filter(task => task.assigneeId)
        const dev = claimed.length === 0
          ? '无'
          : claimed.map(task => {
            const platform = state.platforms.find(item => item.id === task.platformId)?.shortName ?? task.platformId
            const owner = state.users.find(user => user.id === task.assigneeId)?.name ?? task.assigneeId
            const plan = planOf(task.estimateDays, task.plannedStartDate, task.plannedEndDate)
            return `${platform} ${devTaskStatusLabel(task.status)}（${owner}，${plan}）`
          }).join('；')
        const latestTest = (requirement.testRuns || []).length === 0
          ? '无'
          : requirement.testRuns[requirement.testRuns.length - 1]
        return toolOutput(
          `${requirementSummaryLine(state, requirement)}。\n`
          + `需求版本 v${requirement.versions.length}，设计版本 d${requirement.designVersions.length}，`
          + `设计人员 ${userName(state, requirement.designerId) ?? '未认领'}（${planOf(requirement.designEstimateDays, requirement.designPlannedStartDate, requirement.designPlannedEndDate)}），`
          + `测试人员 ${userName(state, requirement.testerId) ?? '未认领'}（${planOf(requirement.testEstimateDays, requirement.testPlannedStartDate, requirement.testPlannedEndDate)}），`
          + `会话 ${requirement.sessions.length} 个。\n`
          + `开发：${dev}\n`
          + `测试：${latestTest === '无' ? '无' : `${testRunLabel(latestTest.status)}${latestTest.note ? `（${latestTest.note}）` : ''}`}\n`
          + (requirement.release ? `发布：${requirement.release.version}（${requirement.release.at}）` : '发布：未发布'),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_design_context',
      '开始或继续一个需求的设计前调用：返回需求状态、设计状态、平台、需求文件夹（不存在时按需求名创建）和已有 HTML 文件。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { state, requirement } = await requirementForExec(local, actorId, args, exec)
        const baseDir = baseDirFor(local, actorId)
        const folder = ensureRequirementFolderFor(local, actorId, state, requirement)
        const files = listDesignFiles(folder, baseDir)
        const fileText = files.length === 0
          ? '无'
          : files.slice(0, 20).map(file => file.relativePath).join('、')
        const prototypes = listPrototypeFiles(folder, baseDir)
        const prototypeText = prototypes.length === 0
          ? '无'
          : prototypes.slice(0, 12).map(file => file.relativePath).join('、')
        // 只说相对会话工作目录的位置，不把本机绝对路径送进模型上下文；模型按这个
        // 相对路径就能写文件，不用再翻源码或猜目录。
        const dshSessionId = exec?.agent?.session?.id
        const recordId = typeof dshSessionId === 'string' && dshSessionId !== ''
          ? findMappedRecord(local, actorId, dshSessionId)
          : null
        const sessionRecord = recordId === null
          ? null
          : (requirement.sessions ?? []).find(item => item.id === recordId) ?? null
        const sessionFolder = recordId === null
          ? ''
          : localUser(local, actorId).sessions?.[recordId]?.folderPath ?? ''
        const relative = sessionFolder === '' ? '' : path.relative(sessionFolder, folder)
        const folderHint = relative !== '' && !path.isAbsolute(relative)
          ? `「${relative}」（相对当前会话工作目录）`
          : `「${path.basename(folder)}」`
        const isDesign = sessionRecord?.type === 'design'
        return toolOutput(
          `${requirement.code}「${requirement.title}」：需求状态 ${statusLabel(requirement.status)}，设计状态 ${designStatusLabel(requirement.designStatus)}，`
          + `设计人员 ${userName(state, requirement.designerId) ?? '未认领'}，平台 ${platformNames(state, requirement.platformIds)}。\n`
          + `需求文件夹：${folderHint}，已在本机创建。\n`
          + `已有原型（${prototypes.length}${isDesign ? '，prototype/ 只作为需求参考，不参与设计交付' : ''}）：${prototypeText}。\n`
          + `已有设计文件（${files.length}）：${fileText}。\n`
          + (isDesign
            ? '这是设计会话：先加载 ui-design 技能；设计稿写进该需求文件夹的 design/（一屏一个 HTML），'
              + '不要覆盖 prototype/ 里的需求原型。需求页的设计画布会自动跟随 design/ 的文件刷新；'
              + '不要调用 wb_preview_page / wb_check_design / wb_look_design，也不要打开画布自带的独立预览面板。'
              + '交付时调用 workbench_deliver_design。'
            : '这是需求会话：做产品原型，一屏一个 HTML 写进该需求文件夹的 prototype/（相对路径见上），'
              + '不要写 design/，不要调用交付工具。写完后由用户在需求页产品卡右上角「打开原型画布」查看。'),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_deliver_design',
      '交付研发工作台中的设计：把设计状态改为已交付并记录设计版本。开发开始后交付会标记“设计已更新”。仅在用户明确要求交付设计/设计完成时调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          summary: { type: 'string', description: '本次设计交付摘要' },
          files: { type: 'array', items: { type: 'string' }, description: '相对需求文件夹的设计文件路径（如 design/01-overview.html）；省略时自动扫描' },
          artifactIds: { type: 'array', items: { type: 'string' }, description: '额外纳入本次设计版本的服务端附件 ID（如已上传的预览图）' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { state, requirement } = await requirementForExec(local, actorId, args, exec)
        const folder = requirementFolder(local, actorId, state, requirement)
        const { files, upload, pendingArtifactIds } = await prepareDesignDelivery(
          local, actorId, state, requirement, folder, args?.files,
        )
        const requested = Array.isArray(args?.artifactIds)
          ? args.artifactIds.filter(id => typeof id === 'string')
          : []
        const artifactIds = [...new Set([...upload.artifactIds, ...pendingArtifactIds, ...requested])]
        const result = await serverAs(actorId, `/requirements/${encodeURIComponent(requirement.id)}/design-deliver`, 'POST', {
          summary: args?.summary,
          files,
          artifactIds,
        })
        const latest = result.requirement.designVersions[result.requirement.designVersions.length - 1]
        return toolOutput(
          `已交付 ${result.requirement.code}「${result.requirement.title}」的设计（d${result.requirement.designVersions.length}），`
          + `状态：设计已交付。设计文件：${latest.files.join('、') || '未记录'}。`
          + (latest.artifactIds?.length ? `本次设计版本包含 ${latest.artifactIds.length} 个服务端文件。` : '')
          + (result.requirement.designUpdatedAt ? '开发已开始，已标记“设计已更新”。' : '')
          + (upload.warnings.length ? `上传提示：${upload.warnings.join('；')}` : ''),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_scope_requirement',
      '调整需求的本期范围：inScope=true 纳入本期，inScope=false 移出到暂缓。仅负责人/管理员可调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          inScope: { type: 'boolean', description: 'true 纳入本期；false 移出本期' },
          reason: { type: 'string', description: '范围调整原因' },
        },
        required: ['inScope'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const result = await actionOnRequirement(local, actorId, args, exec, 'scope', {
          inScope: args?.inScope,
          reason: args?.reason,
        })
        return toolOutput(
          `已把 ${result.requirement.code}「${result.requirement.title}」${result.requirement.inScope ? '纳入本期范围' : '移出本期范围（暂缓）'}，`
          + `当前状态：${statusLabel(result.requirement.status)}。`,
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_dev_setup',
      '首次认领开发时绑定本地 Git 仓库：检查需求目录下的相对仓库路径是 Git 根目录，记录当前分支。仓库必须放在需求目录内；不要把宿主机绝对路径或 .git 凭据写进服务端。认领后、开始改代码前调用一次。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          platformId: { type: 'string', description: '已认领的平台 id' },
          workspacePath: { type: 'string', description: '相对需求目录的仓库路径，例如 repos/trade-server' },
          branch: { type: 'string', description: '当前 Git 分支；省略时保留服务端已有分支' },
        },
        required: ['platformId', 'workspacePath'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { requirement } = await requirementForExec(local, actorId, args, exec)
        const platformId = cleanDevText(args?.platformId, 200)
        const workspacePath = cleanDevText(args?.workspacePath, 500).replace(/\\/g, '/')
        const result = await setupDevWorkspace(local, actorId, requirement, platformId, workspacePath, args?.branch)
        const task = result.requirement.devTasks.find(item => item.platformId === platformId)
        return toolOutput(`开发工作区已就绪：${workspacePath}，分支 ${task?.branch || '待记录'}。本机绝对路径不会同步到团队服务端。`)
      },
    ))

    sub.tools.register(defineTool(
      'workbench_dev_status',
      '查看当前开发任务的工作区和交付状态：本地 Git 分支、未提交文件、服务端记录的开发分支/MR/流水线、自测结果和阻塞原因。不会读取文件正文或修改仓库。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          platformId: { type: 'string', description: '已认领的平台 id' },
        },
        required: ['platformId'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { requirement } = await requirementForExec(local, actorId, args, exec)
        const { task, workspace } = await devWorkspaceForExec(local, actorId, requirement, cleanDevText(args?.platformId, 200))
        const tests = task.selfTests ?? []
        const passed = tests.filter(item => item.status === 'passed').length
        const failed = tests.filter(item => item.status === 'failed').length
        const changes = workspace.changes.length === 0 ? '无' : workspace.changes.slice(0, 30).map(item => `${item.status} ${item.path}`).join('；')
        return toolOutput(
          `${requirement.code} ${args?.platformId}：分支 ${workspace.branch || '（detached HEAD）'}，未提交 ${workspace.changedFiles} 个文件。\n`
          + `变更：${changes}${workspace.changedFiles > 30 ? '…' : ''}\n`
          + `MR：${task.mrUrl || '未创建'}；流水线：${task.pipelineStatus || '未知'}；阻塞：${task.blockedReason || '无'}。\n`
          + `自测：${tests.length} 项（通过 ${passed}，失败 ${failed}）；提测摘要：${task.handoffSummary || '未填写'}。`,
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_dev_summary',
      '保存开发说明和自测结果，为提测做准备。只记录命令执行结果，不自动执行命令。summary 会用于完成开发并通知测试角色；selfTests 会按命令覆盖更新，每个任务最多保留 20 项。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          platformId: { type: 'string', description: '已认领的平台 id' },
          summary: { type: 'string', description: '实现说明、影响范围、风险和注意事项，最多 6000 字' },
          selfTests: {
            type: 'array', maxItems: 20,
            items: {
              type: 'object', additionalProperties: false,
              properties: {
                command: { type: 'string', description: '实际执行的自测命令' },
                status: { type: 'string', enum: ['passed', 'failed', 'skipped'] },
                output: { type: 'string', description: '关键结果或失败原因，最多 4000 字' },
              },
              required: ['command', 'status'],
            },
          },
        },
        required: ['platformId', 'summary'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { requirement } = await requirementForExec(local, actorId, args, exec)
        const platformId = cleanDevText(args?.platformId, 200)
        const tests = Array.isArray(args?.selfTests) ? args.selfTests.map(item => ({
          command: cleanDevText(item?.command, 500),
          status: cleanDevText(item?.status, 20),
          output: cleanDevText(item?.output, 4000),
        })) : []
        const result = await recordDevSelfTests(actorId, requirement, platformId, tests)
        const task = result.requirement.devTasks.find(item => item.platformId === platformId)
        return toolOutput(`已保存 ${task?.selfTests?.length ?? 0} 项自测结果。完成开发时请填写最终提测摘要。`)
      },
    ))

    sub.tools.register(defineTool(
      'workbench_dev_blocker',
      '记录或清除开发阻塞。阻塞会展示在需求页开发卡片上；提测成功时自动清除。仅在用户明确说明被阻塞或阻塞已解决时调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          platformId: { type: 'string', description: '已认领的平台 id' },
          reason: { type: 'string', description: '阻塞原因；留空表示清除阻塞' },
        },
        required: ['platformId'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { requirement } = await requirementForExec(local, actorId, args, exec)
        const reason = cleanDevText(args?.reason, 1000)
        const result = await setDevBlocker(actorId, requirement, cleanDevText(args?.platformId, 200), reason)
        const task = result.requirement.devTasks.find(item => item.platformId === args?.platformId)
        return toolOutput(reason === '' ? '已清除开发阻塞。' : `已记录开发阻塞：${task?.blockedReason || reason}`)
      },
    ))

    sub.tools.register(defineTool(
      'workbench_dev_action',
      '开发阶段操作：claim 认领某端开发（可填预计工期/结束日期，留空待定）；start 开始开发（未认领时自动认领并记录开始时间）；finish 完成开发并提测（接了 GitLab 时创建合并请求）；reopen 重新打开开发。认领不受其他端或测试进度限制。finish 前必须先调用 workbench_dev_setup 绑定仓库，并用 workbench_dev_summary 记录自测结果；finish 的 handoffSummary 为必填提测摘要，自测结果也可随 finish 一起提交。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          action: { type: 'string', enum: ['claim', 'start', 'finish', 'reopen'], description: '开发操作' },
          platformId: { type: 'string', description: '平台 id，例如 trade-server / web / ios' },
          estimateDays: { type: 'number', minimum: 0.1, maximum: 365, description: 'claim 时的预计工期（人天），可留空' },
          endDate: { type: 'string', pattern: '^\\d{4}-\\d{2}-\\d{2}$', description: 'claim 时的预计结束日期 YYYY-MM-DD；和人天同时给时以人天为准' },
          clearEstimate: { type: 'boolean', description: 'claim 时清空工期，改为待定' },
          note: { type: 'string', description: '完成开发备注；finish 时可作为提测摘要的兼容写法' },
          handoffSummary: { type: 'string', description: 'finish 时必填：实现说明、影响范围、自测结论和风险，用于提测通知' },
          selfTests: { type: 'array', maxItems: 20, items: { type: 'object', additionalProperties: false, properties: { command: { type: 'string' }, status: { type: 'string', enum: ['passed', 'failed', 'skipped'] }, output: { type: 'string' } }, required: ['command', 'status'] }, description: 'finish 时可一并提交的自测结果' },
          actualDays: { type: 'number', description: 'finish 时填写实际投入人天（可选，不填按开始到完成时间推算）' },
          blockedReason: { type: 'string', description: 'finish 时填写阻塞原因/超时说明（可选，用于估时偏差复盘）' },
        },
        required: ['action', 'platformId'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const action = String(args?.action ?? '')
        const platformId = String(args?.platformId ?? '')
        const base = { platformId }
        let path = ''
        let body = base
        if (action === 'claim') {
          path = 'dev-claim'
          body = {
            ...base,
            estimateDays: args?.estimateDays,
            endDate: args?.endDate,
            clearEstimate: args?.clearEstimate === true,
          }
        } else if (action === 'start') {
          path = 'dev-start'
        } else if (action === 'finish') {
          path = 'dev-finish'
          body = { ...base, note: args?.note, handoffSummary: args?.handoffSummary, selfTests: args?.selfTests, actualDays: args?.actualDays, blockedReason: args?.blockedReason }
        } else if (action === 'reopen') {
          path = 'dev-reopen'
        } else {
          throw httpError(400, 'action 只能是 claim / start / finish / reopen')
        }
        const result = await actionOnRequirement(local, actorId, args, exec, path, body)
        const task = result.requirement.devTasks.find(item => item.platformId === platformId)
        const plan = task?.estimateDays != null
          ? ` 预计 ${task.estimateDays} 人天（${task.plannedStartDate ?? '待定'} → ${task.plannedEndDate ?? '待定'}）。`
          : (action === 'claim' ? ' 工期待定，之后可再补。' : '')
        return toolOutput(
          `已${actionLabel(action)}：${result.requirement.code}「${result.requirement.title}」的 ${platformId}`
          + `。任务状态 ${task ? devTaskStatusLabel(task.status) : '未知'}，需求状态 ${statusLabel(result.requirement.status)}。`
          + plan
          + (task?.estimateDays != null && task?.actualDays != null
            ? ` 实际 ${task.actualDays} 人天。`
            : '')
          + (task?.blockedReason ? ` 阻塞：${task.blockedReason}。` : '')
          + (task?.mrUrl ? ` MR：${task.mrUrl}` : ''),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_test_action',
      '测试阶段操作：claim 认领测试负责人（开发没完成也可以先认领；可填预计工期/结束日期，留空待定）；start 开始测试；pass 测试通过；fail 测试不通过并记录缺陷。仅测试/负责人/管理员可调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          action: { type: 'string', enum: ['claim', 'start', 'pass', 'fail'], description: '测试操作' },
          estimateDays: { type: 'number', minimum: 0.1, maximum: 365, description: 'claim 时的预计工期（人天），可留空' },
          endDate: { type: 'string', pattern: '^\\d{4}-\\d{2}-\\d{2}$', description: 'claim 时的预计结束日期 YYYY-MM-DD' },
          clearEstimate: { type: 'boolean', description: 'claim 时清空工期，改为待定' },
          note: { type: 'string', description: '测试结论说明' },
          bugUrl: { type: 'string', description: '测试不通过时的缺陷链接' },
        },
        required: ['action'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const action = String(args?.action ?? '')
        let path = ''
        let body = { note: args?.note, bugUrl: args?.bugUrl }
        if (action === 'claim') {
          path = 'test-claim'
          body = {
            estimateDays: args?.estimateDays,
            endDate: args?.endDate,
            clearEstimate: args?.clearEstimate === true,
          }
        } else if (action === 'start') {
          path = 'test-start'
          body = {}
        } else if (action === 'pass') {
          path = 'test-pass'
        } else if (action === 'fail') {
          path = 'test-fail'
        } else {
          throw httpError(400, 'action 只能是 claim / start / pass / fail')
        }
        const result = await actionOnRequirement(local, actorId, args, exec, path, body)
        return toolOutput(
          `已对 ${result.requirement.code}「${result.requirement.title}」${action === 'claim' ? '认领测试' : action === 'start' ? '开始测试' : actionLabel(action)}，`
          + `当前状态：${statusLabel(result.requirement.status)}。`
          + (args?.bugUrl ? ` 缺陷：${args.bugUrl}` : ''),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_release_action',
      '发布阶段操作：freeze 测试通过后冻结；unfreeze 解冻；release 发布并记录版本号；complete 发布后完成验收（进入已完成）；cancel 取消/废弃需求。仅负责人/管理员可调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          action: { type: 'string', enum: ['freeze', 'unfreeze', 'release', 'complete', 'cancel'], description: '发布/终态操作' },
          version: { type: 'string', description: 'release 时的版本号，例如 v1.2.0' },
        },
        required: ['action'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const action = String(args?.action ?? '')
        if (!['freeze', 'unfreeze', 'release', 'complete', 'cancel'].includes(action)) {
          throw httpError(400, 'action 只能是 freeze / unfreeze / release / complete / cancel')
        }
        const result = await actionOnRequirement(local, actorId, args, exec, action, {
          version: args?.version,
        })
        return toolOutput(
          `已${actionLabel(action)} ${result.requirement.code}「${result.requirement.title}」，`
          + `当前状态：${statusLabel(result.requirement.status)}。`
          + (result.requirement.release ? ` 发布版本：${result.requirement.release.version}。` : ''),
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_overview',
      '查看跨项目的人员负载总览：每个成员在手的开发任务数、估时人天与负责需求数。只读。',
      { type: 'object', additionalProperties: false, properties: {} },
      async (_args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const data = await serverAs(actorId, '/overview')
        const users = Array.isArray(data?.overview?.users) ? data.overview.users : []
        if (users.length === 0) return toolOutput('当前没有需要展示的人员负载。')
        const totals = data?.overview?.totals ?? {}
        const lines = users
          .slice(0, 40)
          .map((item) => `${item.name}：在手 ${item.openTasks} 个任务 / ${item.openEstimateDays} 人天，负责需求 ${item.ownedRequirements} 个`)
        return toolOutput(
          `人员负载总览（共 ${totals.requirements ?? 0} 条需求，在手任务 ${totals.openTasks ?? 0} 个）：\n${lines.join('\n')}`,
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_version_diff',
      '对比需求两个提交版本之间的差异：正文、验收标准、摘要与原型屏增删。只读。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          from: { type: 'integer', description: '旧版本号' },
          to: { type: 'integer', description: '新版本号' },
        },
        required: ['from', 'to'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { requirement } = await requirementForExec(local, actorId, args, exec)
        const from = Number(args?.from)
        const to = Number(args?.to)
        if (!Number.isInteger(from) || !Number.isInteger(to)) {
          throw httpError(400, 'from / to 需要是整数版本号')
        }
        const data = await serverAs(
          actorId,
          `/requirements/${encodeURIComponent(requirement.id)}/versions/diff?from=${from}&to=${to}`,
        )
        const diff = data?.diff ?? {}
        const doc = diff.document ?? {}
        const screens = diff.prototypeScreens ?? {}
        const tag = (a, b) => (a === b ? '（无变化）' : '（有变化）')
        return toolOutput([
          `${requirement.code} 版本对比 v${from} → v${to}`,
          `摘要${tag(diff.versionSummary?.from, diff.versionSummary?.to)}`,
          `正文${tag(doc.body?.from, doc.body?.to)}`,
          `验收标准${tag(doc.acceptanceCriteria?.from, doc.acceptanceCriteria?.to)}`,
          `原型屏新增：${(screens.added ?? []).join('、') || '无'}；删除：${(screens.removed ?? []).join('、') || '无'}`,
        ].join('\n'))
      },
    ))

    sub.tools.register(defineTool(
      'workbench_gitlab_retry',
      '某个开发任务的 GitLab 同步失败后手动重试：branch 重建分支 / mr 补建合并请求 / pipeline 同步流水线。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          platformId: { type: 'string', description: '平台 id，例如 trade-server' },
          action: { type: 'string', enum: ['branch', 'mr', 'pipeline'], description: '重试动作，默认 branch' },
        },
        required: ['platformId'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { requirement } = await requirementForExec(local, actorId, args, exec)
        const platformId = String(args?.platformId ?? '').trim()
        if (platformId === '') throw httpError(400, '缺少 platformId')
        const action = String(args?.action ?? 'branch')
        const data = await serverAs(
          actorId,
          `/requirements/${encodeURIComponent(requirement.id)}/gitlab-retry`,
          'POST',
          { platformId, action },
        )
        const detail = data?.branch
          ? `分支：${data.branch}`
          : data?.mrUrl
            ? `合并请求：${data.mrUrl}`
            : data?.status
              ? `流水线：${data.status}`
              : ''
        return toolOutput(`已重试 ${requirement.code} 的 GitLab ${action}。${detail}`)
      },
    ))

    sub.tools.register(defineTool(
      'workbench_move_requirement',
      '把需求移动到另一个迭代，服务端会按目标迭代重新编号。仅负责人/管理员可调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          requirement: { type: 'string', description: '需求编号；省略则取当前会话绑定的需求' },
          iteration: { type: 'string', description: '目标迭代 id、编码或短码，例如 2026-S12' },
        },
        required: ['iteration'],
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const { state, requirement } = await requirementForExec(local, actorId, args, exec)
        const iterationRef = String(args?.iteration ?? '').trim()
        const iteration = iterationFromState(state, iterationRef)
        if (!iteration) throw httpError(404, `找不到迭代「${iterationRef}」`)
        const result = await serverAs(actorId, `/iterations/${encodeURIComponent(iteration.id)}/move-requirement`, 'POST', {
          requirement: requirement.id,
        })
        return toolOutput(
          `已把 ${requirement.code}「${requirement.title}」移动到 ${iteration.code}，新编号 ${result.requirement.code}。`,
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_iteration_update',
      '迭代管理：修改名称/阶段/状态/日期，或 archive/restore 归档恢复。仅负责人/管理员可调用。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          iteration: { type: 'string', description: '迭代 id、编码或短码；省略取当前迭代' },
          name: { type: 'string', description: '迭代名称' },
          phase: { type: 'string', description: '迭代阶段，例如 需求 / 设计 / 开发 / 测试' },
          status: { type: 'string', enum: ['planning', 'in_progress', 'done'], description: '迭代状态' },
          startDate: { type: 'string', pattern: '^\\d{4}-\\d{2}-\\d{2}$', description: '开始日期 YYYY-MM-DD' },
          endDate: { type: 'string', pattern: '^\\d{4}-\\d{2}-\\d{2}$', description: '结束日期 YYYY-MM-DD' },
          archived: { type: 'boolean', description: 'true 归档；false 恢复' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const state = await stateFor(actorId)
        const iteration = iterationFromState(state, args?.iteration)
        if (!iteration) throw httpError(404, `找不到迭代「${args?.iteration || '当前迭代'}」`)
        const hasFieldUpdates = ['name', 'phase', 'status', 'startDate', 'endDate'].some(k => args?.[k] !== undefined)
        let latestIteration = iteration
        if (hasFieldUpdates) {
          const result = await serverAs(actorId, `/iterations/${encodeURIComponent(iteration.id)}`, 'POST', {
            name: args?.name,
            phase: args?.phase,
            status: args?.status,
            startDate: args?.startDate,
            endDate: args?.endDate,
          })
          latestIteration = result.iteration
        }
        if (typeof args?.archived === 'boolean') {
          const result = await serverAs(
            actorId,
            `/iterations/${encodeURIComponent(iteration.id)}/${args.archived ? 'archive' : 'restore'}`,
            'POST',
            {},
          )
          latestIteration = result.iteration ?? latestIteration
          if (!hasFieldUpdates) {
            return toolOutput(`迭代 ${latestIteration.code} 已${args.archived ? '归档' : '恢复'}。`)
          }
          return toolOutput(
            `迭代 ${latestIteration.code}「${latestIteration.name}」已更新并${args.archived ? '归档' : '恢复'}：`
            + `状态 ${iterationStatusLabel(latestIteration.status)}，${latestIteration.startDate || '待定'} ~ ${latestIteration.endDate || '待定'}。`,
          )
        }
        return toolOutput(
          `迭代 ${latestIteration.code}「${latestIteration.name}」已更新：`
          + `状态 ${iterationStatusLabel(latestIteration.status)}，${latestIteration.startDate || '待定'} ~ ${latestIteration.endDate || '待定'}。`,
        )
      },
    ))

    sub.tools.register(defineTool(
      'workbench_iteration_status',
      '查看迭代概览：需求状态、范围、设计、开发、测试、计划日期和负责人。只读。不传 iteration 时取当前用户选中的迭代。',
      {
        type: 'object',
        additionalProperties: false,
        properties: {
          iteration: { type: 'string', description: '迭代编码或 id；省略则取当前用户选中的迭代' },
        },
      },
      async (args, exec) => {
        const actorId = actorIdFromExec(local, exec)
        const state = await stateFor(actorId)
        const iteration = iterationFromState(state, args?.iteration)
        if (!iteration) throw httpError(404, `找不到迭代「${args?.iteration || '当前迭代'}」`)
        const requirements = state.requirements.filter(item => item.iterationId === iteration.id)
        const inScope = requirements.filter(item => item.inScope)
        const outside = requirements.filter(item => !item.inScope)
        const unclaimed = inScope.filter(item => item.status === 'published'
          && !item.designerId
          && (item.devTasks ?? []).length === 0
          && !item.testerId)
        const dev = requirements.filter(item => item.status === 'in_progress')
        const test = requirements.filter(item => ['dev_done', 'testing', 'test_failed'].includes(item.status))
        const planned = inScope
          .filter(item => item.plannedStartDate && item.plannedEndDate)
          .map(item => `${item.code} ${item.plannedStartDate}~${item.plannedEndDate}`)
        const lines = requirements.length === 0
          ? ['（还没有需求）']
          : [...requirements]
            .sort((a, b) => a.code.localeCompare(b.code))
            .map(item => `- ${requirementSummaryLine(state, item)}`)
        return toolOutput(
          `迭代 ${iteration.code}「${iteration.name}」：${iteration.startDate || '待定'} ~ ${iteration.endDate || '待定'}，`
          + `需求 ${requirements.length} 个，本期 ${inScope.length} 个，无人认领 ${unclaimed.length} 个，范围外 ${outside.length} 个，`
          + `开发中 ${dev.length} 个，待测试/测试中 ${test.length} 个。\n`
          + (planned.length ? `自动排期：${planned.join('；')}。\n` : '')
          + lines.join('\n'),
        )
      },
    ))
  })
}
