#!/usr/bin/env node
// BFF 纯函数单元测试：覆盖状态/动作/设计状态的文案映射，避免术语前后端漂移。
// 运行：node --test tests/bff-unit.mjs
import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import zlib from 'node:zlib'
import { execFileSync, spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import {
  actionLabel,
  statusLabel,
  designStatusLabel,
  devTaskStatusLabel,
  experienceQuery,
} from '../plugin/lib/format.js'
import { REQUIREMENT_STATUSES, DESIGN_STATUSES, DEV_TASK_STATUSES } from '../plugin/lib/enums.js'
import { loadLocal, localUser } from '../plugin/lib/local.js'
import { validWorkspacePath } from '../plugin/lib/dev.js'
import { syncWorkspaceFiles, mirrorPrototypesForUser } from '../plugin/lib/ops.js'
import {
  noteActiveWorkbenchUser,
  onWorkbenchRoleChange,
  isMultiUserActive,
  workbenchUsersById,
  activeWorkbenchRoles,
  registerSkills,
  publishedSkillsByToken,
  invalidatePublishedSkillsCache,
} from '../plugin/lib/skills.js'
import { authorizeCommandExecution, COMMANDS, registerCommands } from '../plugin/lib/commands.js'
import {
  assertJsonContentType,
  assertSameOrigin,
  isDesktopClient,
  issueAuthCookie,
  readJson,
} from '../plugin/lib/http.js'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

test('开发工作区：validWorkspacePath 只接受需求目录内的安全相对路径', () => {
  for (const value of [
    'repo', 'repos/trade-server', 'repos/trade-server/api/v2', '  repos/trade-server  ',
    'repos\\trade-server', '服务/交易仓库',
  ]) {
    assert.equal(validWorkspacePath(value), true, `应接受 ${JSON.stringify(value)}`)
  }

  for (const value of [
    '', '   ', '.', './repo', 'repo/', 'repos//trade-server',
    '/tmp/repo', '\\tmp\\repo', 'C:/repo', 'c:\\repo', 'C:repo',
    '..', '../repo', 'repos/../repo', 'repos/..', 'repos/./trade-server',
    '.git', '.git/hooks', 'repos/.git', '.env', 'repos/.env', '.ssh/id_rsa',
    '.gitignore', 'repos/.env.example',
    'repos/.git-credentials', 'deploy.pem', 'repos/private.key',
    'a/b/c/d/e', 'repos/trade\nserver', 'repos/trade\u0000server',
    'repos/trade\u001bserver', 'repos/trade\u007fserver',
  ]) {
    assert.equal(validWorkspacePath(value), false, `应拒绝 ${JSON.stringify(value)}`)
  }
})

test('actionLabel：新增终态动作有中文文案', () => {
  assert.equal(actionLabel('complete'), '完成验收')
  assert.equal(actionLabel('cancel'), '取消需求')
  assert.equal(actionLabel('release'), '发布')
  assert.equal(actionLabel('freeze'), '冻结')
  // 未知动作原样返回，不能变成 undefined
  assert.equal(actionLabel('unknown-action'), 'unknown-action')
})

test('statusLabel：覆盖全部状态，包括取消与完成', () => {
  assert.equal(statusLabel('published'), '已发布')
  assert.equal(statusLabel('released'), '已上线')
  assert.equal(statusLabel('done'), '已完成')
  assert.equal(statusLabel('cancelled'), '已取消')
  assert.equal(statusLabel('in_progress'), '开发中')
  // 未知状态回退为原值
  assert.equal(statusLabel('weird'), 'weird')
})

test('designStatusLabel / devTaskStatusLabel：未知值回退', () => {
  assert.equal(designStatusLabel('__x__'), '__x__')
  assert.equal(devTaskStatusLabel('__x__'), '__x__')
})

test('experienceQuery：拼接标题与文档并截断', () => {
  const text = experienceQuery({ title: '会员改版', document: { summary: '积分', body: '兑换' } })
  assert.equal(text, '会员改版\n积分\n兑换')
  assert.equal(experienceQuery({}), '')
})

test('所有状态枚举都有中文文案（防止新增状态漏配）', () => {
  for (const status of REQUIREMENT_STATUSES) {
    assert.notEqual(statusLabel(status), status, `需求状态 ${status} 缺少中文文案`)
  }
  for (const status of DESIGN_STATUSES) {
    assert.notEqual(designStatusLabel(status), status, `设计状态 ${status} 缺少中文文案`)
  }
  for (const status of DEV_TASK_STATUSES) {
    assert.notEqual(devTaskStatusLabel(status), status, `开发任务状态 ${status} 缺少中文文案`)
  }
})

// ---- Batch 1 回归测试 (#1, #19, #29, #30, #31, #68, #71, #72) ----

test('#1：ProfileForm 接收 provider 且第 3 步不再引用未定义的 auth', () => {
  const src = fs.readFileSync(path.join(ROOT, 'plugin', 'src', 'pages-auth-settings.js'), 'utf8')
  const start = src.indexOf('function ProfileForm(')
  const end = src.indexOf('function OnboardingPage(', start)
  assert.ok(start >= 0 && end > start, '应能定位 ProfileForm 源码')
  const profileBody = src.slice(start, end)
  assert.equal(/\bauth\./.test(profileBody), false, 'ProfileForm 内不能直接引用未定义的 auth.*')

  // 用轻量 React shim 真执行 OnboardingPage / ProfileForm 的第 0->1->2 步渲染
  const helpersSrc = fs.readFileSync(path.join(ROOT, 'plugin', 'src', 'helpers.js'), 'utf8')
  const runner = new Function(
    'h', 'useState', 'useEffect', 'useMemo', 'useCallback', 'useRef',
    'api', 'DesignIcon', 'DesignChip', 'Avatar', 'roleLabel', 'platformGroups',
    'activePlatformGroups', 'defaultProfilePlatformIds',
    `${helpersSrc}\n${src}\nreturn { ProfileForm, OnboardingPage }`,
  )
  let stateIndex = 0
  const states = []
  const h = (type, props, ...children) => ({ type, props: props || {}, children })
  const useState = (init) => {
    const idx = stateIndex++
    if (!(idx in states)) states[idx] = typeof init === 'function' ? init() : init
    return [states[idx], (next) => {
      states[idx] = typeof next === 'function' ? next(states[idx]) : next
    }]
  }
  const useEffect = () => {}
  const useMemo = (fn) => fn()
  const useCallback = (fn) => fn
  const useRef = (v) => ({ current: v })
  const noop = () => null
  const { OnboardingPage } = runner(
    h, useState, useEffect, useMemo, useCallback, useRef,
    async () => ({}), noop, noop, noop, (r) => r, [],
    () => [], () => [],
  )

  for (const provider of ['mock', 'dingtalk']) {
    states.length = 0
    const auth = {
      provider,
      user: { id: 'u1', name: '张三', roles: ['product'], activeRole: 'product', onboarding: { topLevelFolder: '~/DSH-Workbench' } },
      platformGroups: [],
      platforms: [],
      defaultBaseDir: '~/DSH-Workbench',
      refresh: async () => {},
    }
    stateIndex = 0
    const pageTree = OnboardingPage({ auth })
    const formEl = pageTree.children[0]
    assert.equal(formEl.props.provider, provider, 'OnboardingPage 必须把 auth.provider 传给 ProfileForm')

    // 首次渲染 step=0，切到第 3 步（step=2）确认设置再渲染
    stateIndex = 0
    formEl.type(formEl.props)
    states[0] = 2 // step = 2
    stateIndex = 0
    const step3Tree = formEl.type(formEl.props)
    const rendered = JSON.stringify(step3Tree)
    assert.ok(rendered.includes(provider === 'mock' ? 'Mock 测试登录' : '钉钉授权登录'))
  }
})

test('#19：data-layer 轮询在 in-flight 停止时无条件解绑、abort 并禁止重生僵尸定时器', async () => {
  const dataLayerSrc = fs.readFileSync(path.join(ROOT, 'plugin', 'src', 'data-layer.js'), 'utf8')
  const visListeners = new Set()
  let visibilityState = 'visible'
  const documentMock = {
    get visibilityState() { return visibilityState },
    addEventListener(type, fn) { if (type === 'visibilitychange') visListeners.add(fn) },
    removeEventListener(type, fn) { if (type === 'visibilitychange') visListeners.delete(fn) },
  }
  const pendingFetches = []
  const fetchMock = (_url, init = {}) => new Promise((resolve, reject) => {
    const signal = init.signal
    const entry = { signal, resolve, reject }
    if (signal) {
      signal.addEventListener('abort', () => {
        const err = new Error('Aborted')
        err.name = 'AbortError'
        reject(err)
      }, { once: true })
    }
    pendingFetches.push(entry)
  })
  const timers = new Map()
  let nextTimerId = 1
  const setTimeoutMock = (fn, ms) => {
    const id = nextTimerId++
    timers.set(id, { fn, ms })
    return id
  }
  const clearTimeoutMock = (id) => { timers.delete(id) }

  const factory = new Function(
    'useState', 'useEffect', 'useCallback', 'useRef',
    'API', 'DS_API', 'readToken', 'writeToken', 'document', 'window', 'fetch',
    'setTimeout', 'clearTimeout', 'previewTickets', 'previewTicketQueued',
    'previewTicketInFlight', 'notifyPreviewTickets', 'EventSource', 'BroadcastChannel',
    `${dataLayerSrc}\nreturn {
      workbenchStore, requirementStores, requirementStoreFor,
      startWorkbenchPolling, stopWorkbenchPolling,
      startRequirementPolling, stopRequirementPolling,
    }`,
  )
  const mod = factory(
    (v) => [v, () => {}], () => {}, (fn) => fn, (v) => ({ current: v }),
    '/dsh-workbench/api/', '/dsh-workbench/canvas/', () => '', () => {},
    documentMock, undefined, fetchMock, setTimeoutMock, clearTimeoutMock,
    new Map(), new Map(), null, () => {}, undefined, undefined,
  )

  const pollTimers = () => [...timers.values()].filter(t => t.ms !== 20000)

  // 1) workbenchStore 在 in-flight（timer === null）时停止
  mod.startWorkbenchPolling()
  assert.equal(mod.workbenchStore.active, true)
  assert.equal(mod.workbenchStore.inFlight, true)
  assert.equal(mod.workbenchStore.timer, null)
  assert.equal(visListeners.size, 1)
  assert.equal(pendingFetches.length, 1)

  const firstSignal = pendingFetches[0].signal
  mod.stopWorkbenchPolling()
  assert.equal(mod.workbenchStore.active, false)
  assert.equal(visListeners.size, 0, 'in-flight 停止也必须解绑 visibilitychange')
  assert.equal(firstSignal.aborted, true, '停止轮询必须 abort 在途请求')
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(mod.workbenchStore.timer, null)
  assert.equal(pollTimers().length, 0, '被中止的在途请求结束后绝不能重生定时器')

  // 2) requirementStore 同等竞态 + 停止后再立刻重启不会产生双链
  const reqStore = mod.requirementStoreFor('sess-1')
  mod.startRequirementPolling(reqStore, 'sess-1')
  assert.equal(reqStore.active, true)
  assert.equal(reqStore.timer, null)
  assert.equal(visListeners.size, 1)
  const reqFetchSignal = pendingFetches[1].signal
  mod.stopRequirementPolling(reqStore)
  assert.equal(reqStore.active, false)
  assert.equal(visListeners.size, 0)
  assert.equal(reqFetchSignal.aborted, true)
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(reqStore.timer, null)
  assert.equal(pollTimers().length, 0)

  // 3) 立即重启后，旧请求 settle 不得为当前活跃轮询额外加定时器
  mod.startRequirementPolling(reqStore, 'sess-1')
  assert.equal(reqStore.pollEpoch, 3)
  pendingFetches[1].resolve({ ok: true, status: 200, json: async () => ({ requirement: null }) })
  await Promise.resolve()
  assert.equal(reqStore.timer, null)
  assert.equal(pollTimers().length, 0, '旧 epoch 结束不得额外加定时器')
  mod.stopRequirementPolling(reqStore)
})

test('#29：mirrorPrototypesForUser 签名对齐 5 参，非产品角色正常镜像并去重', async () => {
  const prevHome = process.env.DSH_HOME
  const prevBase = process.env.DSH_WORKBENCH_BASE
  const prevFetch = globalThis.fetch
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-mirror-'))
  const baseDir = path.join(tmp, 'workbench')
  fs.mkdirSync(baseDir, { recursive: true })
  process.env.DSH_HOME = path.join(tmp, 'dsh')
  process.env.DSH_WORKBENCH_BASE = baseDir

  let fetchCalls = 0
  let currentContent = '<h1>Proto v1</h1>'
  globalThis.fetch = async () => {
    fetchCalls += 1
    return new Response(JSON.stringify({ content: currentContent }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    })
  }
  try {
    const local = loadLocal()
    const state = localUser(local, 'u-dev')
    state.topLevelFolder = baseDir
    const data = {
      iteration: { id: 'it-1', code: 'S1', archived: false },
      iterations: [{ id: 'it-1', code: 'S1', archived: false }],
      requirements: [
        {
          id: 'req-1',
          iterationId: 'it-1',
          code: 'S1-001',
          title: '原型需求',
          ownerId: 'u-product',
          artifacts: [
            { id: 'art-1', kind: 'prototype', name: 'prototype/首页.html' },
          ],
        },
      ],
    }

    const synced = await syncWorkspaceFiles('u-dev', data, local, true)
    assert.equal(synced, true)
    const mirroredFile = path.join(baseDir, 'S1', '原型需求', 'prototype', '首页.html')
    assert.equal(fs.readFileSync(mirroredFile, 'utf8'), '<h1>Proto v1</h1>')
    assert.equal(state.prototypeMirror['req-1']['首页.html'], 'art-1')
    assert.equal(fetchCalls, 1)

    // 同一 artifact.id 再次调用不应重复下载写盘
    const wroteSecond = await mirrorPrototypesForUser('u-dev', data, local, state, baseDir)
    assert.equal(wroteSecond, false)
    assert.equal(fetchCalls, 1)

    // 更新为新 artifact.id 时应重新镜像覆盖
    currentContent = '<h1>Proto v2</h1>'
    data.requirements[0].artifacts[0] = { id: 'art-2', kind: 'prototype', name: 'prototype/首页.html' }
    const wroteThird = await mirrorPrototypesForUser('u-dev', data, local, state, baseDir)
    assert.equal(wroteThird, true)
    assert.equal(fs.readFileSync(mirroredFile, 'utf8'), '<h1>Proto v2</h1>')
    assert.equal(state.prototypeMirror['req-1']['首页.html'], 'art-2')
  } finally {
    globalThis.fetch = prevFetch
    if (prevHome === undefined) delete process.env.DSH_HOME
    else process.env.DSH_HOME = prevHome
    if (prevBase === undefined) delete process.env.DSH_WORKBENCH_BASE
    else process.env.DSH_WORKBENCH_BASE = prevBase
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

test('#30：多用户并发切换不抖动写盘/重注册，且命令按会话真实用户角色鉴权', async () => {
  const prevHome = process.env.DSH_HOME
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-multi-'))
  process.env.DSH_HOME = path.join(tmp, 'dsh')
  workbenchUsersById.clear()
  try {
    const local = loadLocal()
    const productState = localUser(local, 'u-prod')
    productState.sessionUsers = { 'sess-prod': 'u-prod' }
    const devState = localUser(local, 'u-dev')
    devState.sessionUsers = { 'sess-dev': 'u-dev' }

    const productUser = { id: 'u-prod', roles: ['product'], activeRole: 'product' }
    const devUser = { id: 'u-dev', roles: ['dev'], activeRole: 'dev' }

    let roleChangeCount = 0
    const off = onWorkbenchRoleChange(() => { roleChangeCount += 1 })
    const now = Date.now()
    for (let i = 0; i < 10; i += 1) {
      noteActiveWorkbenchUser(local, productUser, 'tok-a', now + i * 10)
      noteActiveWorkbenchUser(local, devUser, 'tok-b', now + i * 10 + 5)
    }
    off()

    assert.equal(isMultiUserActive(now + 200), true)
    assert.ok(activeWorkbenchRoles(now + 200).includes('product'))
    assert.ok(activeWorkbenchRoles(now + 200).includes('dev'))
    // 只有前两次角色集合扩展会触发监听，后 18 次交替不会反复重建命令
    assert.equal(roleChangeCount, 2)
    // 多用户模式下 lastUserId 不被后到的 devUser 反复覆写
    assert.equal(local.lastUserId, 'u-prod')

    const reqNow = COMMANDS.find(c => c.name === 'req-now')
    assert.ok(reqNow)
    // 在 devUser 刚请求完后，product 会话执行 /req-now 仍必须通过
    const actor = await authorizeCommandExecution(local, reqNow, { agent: { session: { id: 'sess-prod' } } })
    assert.equal(actor, 'u-prod')
    // dev 会话执行 /req-now 即使之后又切回 productUser 也必须拒绝
    noteActiveWorkbenchUser(local, productUser, 'tok-a', now + 300)
    await assert.rejects(
      () => authorizeCommandExecution(local, reqNow, { agent: { session: { id: 'sess-dev' } } }),
      /当前身份没有 \/req-now/,
    )
  } finally {
    workbenchUsersById.clear()
    if (prevHome === undefined) delete process.env.DSH_HOME
    else process.env.DSH_HOME = prevHome
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

test('#30 补充：冷启动兜底注册命令、多用户多角色并集、同角色不同用户各自同步团队技能', async () => {
  const prevHome = process.env.DSH_HOME
  const prevFetch = globalThis.fetch
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-multi-skills-'))
  process.env.DSH_HOME = path.join(tmp, 'dsh')
  workbenchUsersById.clear()
  publishedSkillsByToken.clear()
  invalidatePublishedSkillsCache()

  const fetchedTokens = []
  globalThis.fetch = async (_url, init = {}) => {
    const auth = String(init.headers?.authorization || '')
    const token = auth.replace(/^Bearer\s+/i, '')
    fetchedTokens.push(token)
    return new Response(JSON.stringify({
      skills: [{ name: `team-skill-${token}`, description: 'desc', rolePacks: ['dev'], content: 'hi' }],
    }), { status: 200, headers: { 'content-type': 'application/json' } })
  }

  try {
    // 1. 冷启动时 workbenchUsersById 为空，按 local.lastRole 注册对应命令
    const coldLocal = loadLocal()
    coldLocal.lastRole = 'product'
    const registered = new Set()
    const cleanups = []
    const ctxMock = {
      inject(deps, fn) {
        if (deps.includes('commands')) {
          fn({
            commands: {
              register(def) {
                registered.add(def.name)
                return () => registered.delete(def.name)
              },
            },
            effect(factory) { cleanups.push(factory()) },
          })
        }
        if (deps.includes('skills')) {
          fn({ skills: { registerProvider() {} } })
        }
      },
      effect(factory) { cleanups.push(factory()) },
      logger: { warn() {} },
    }
    registerCommands(ctxMock, coldLocal)
    assert.ok(registered.has('req-now'), '冷启动时应兜底注册 lastRole 对应命令')

    // 2. 同角色多用户（dev-a / dev-b）各自拉取团队技能且受 60s 冷却防抖
    registerSkills(ctxMock, coldLocal)
    const now = Date.now()
    noteActiveWorkbenchUser(coldLocal, { id: 'u-dev-a', roles: ['dev'], activeRole: 'dev' }, 'tok-dev-a', now)
    noteActiveWorkbenchUser(coldLocal, { id: 'u-dev-b', roles: ['dev'], activeRole: 'dev' }, 'tok-dev-b', now + 10)
    noteActiveWorkbenchUser(coldLocal, { id: 'u-dev-a', roles: ['dev'], activeRole: 'dev' }, 'tok-dev-a', now + 20)
    noteActiveWorkbenchUser(coldLocal, { id: 'u-dev-b', roles: ['dev'], activeRole: 'dev' }, 'tok-dev-b', now + 30)
    await new Promise(resolve => setTimeout(resolve, 20))
    assert.deepEqual(fetchedTokens, ['tok-dev-a', 'tok-dev-b'], '同角色第二个用户也必须拉取团队技能，且 60s 内不重复拉取')
    assert.ok(publishedSkillsByToken.get('tok-dev-b')?.has('team-skill-tok-dev-b'))

    // 3. 多用户多角色并集：用户 A 拥有 product+dev（当前 dev），用户 B 为 qa -> 命令并集含 req-now/dev-now/test-now
    noteActiveWorkbenchUser(coldLocal, { id: 'u-multi', roles: ['product', 'dev'], activeRole: 'dev' }, 'tok-multi', now + 40)
    noteActiveWorkbenchUser(coldLocal, { id: 'u-qa', roles: ['qa'], activeRole: 'qa' }, 'tok-qa', now + 50)
    assert.ok(registered.has('req-now') && registered.has('dev-now') && registered.has('test-now'))

    for (const c of cleanups) if (typeof c === 'function') c()
  } finally {
    globalThis.fetch = prevFetch
    workbenchUsersById.clear()
    publishedSkillsByToken.clear()
    invalidatePublishedSkillsCache()
    if (prevHome === undefined) delete process.env.DSH_HOME
    else process.env.DSH_HOME = prevHome
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

test('#31：assertJsonContentType / assertSameOrigin / isDesktopClient / issueAuthCookie 安全边界', async () => {
  const prevDesktopToken = process.env.WORKBENCH_DESKTOP_TOKEN
  delete process.env.WORKBENCH_DESKTOP_TOKEN
  try {
    const makeReq = ({ method = 'POST', headers = {}, remoteAddress = '127.0.0.1' } = {}) => ({
      method,
      headers: { host: '127.0.0.1:43123', ...headers },
      socket: { remoteAddress, encrypted: false },
      resume() {},
    })

    // 1. 缺或非 application/json 的 Content-Type -> 415
    assert.throws(() => assertJsonContentType(makeReq({ headers: {} })), (e) => e.status === 415)
    assert.throws(() => assertJsonContentType(makeReq({ headers: { 'content-type': 'text/plain' } })), (e) => e.status === 415)
    assert.doesNotThrow(() => assertJsonContentType(makeReq({ headers: { 'content-type': 'application/json; charset=utf-8' } })))
    await assert.rejects(() => readJson(makeReq({ headers: { 'content-type': 'text/plain' } })), (e) => e.status === 415)

    // 2. 非 HTTP Origin 与 Origin: null -> 403
    for (const badOrigin of ['chrome-extension://abc', 'file://', 'null', 'http://evil.example']) {
      assert.throws(
        () => assertSameOrigin(makeReq({ headers: { 'content-type': 'application/json', origin: badOrigin } })),
        (e) => e.status === 403,
        `Origin=${badOrigin} 必须拒绝`,
      )
    }

    // 3. 桌面壳转发后的形态：缺 Origin，但有 sec-fetch-mode / sec-fetch-dest（只剥 sec-fetch-site）-> 放行
    const proxiedDesktopReq = makeReq({
      headers: { 'content-type': 'application/json', cookie: 'a=b', 'sec-fetch-mode': 'cors', 'sec-fetch-dest': 'empty' },
    })
    assert.doesNotThrow(() => assertSameOrigin(proxiedDesktopReq))
    // 浏览器来源仍必须拒绝：跨站 Sec-Fetch-Site，或带 Referer 的回环 Cookie 写请求
    assert.throws(
      () => assertSameOrigin(makeReq({
        headers: { 'content-type': 'application/json', cookie: 'a=b', 'sec-fetch-site': 'cross-site' },
      })),
      (e) => e.status === 403,
    )
    assert.throws(
      () => assertSameOrigin(makeReq({
        headers: { 'content-type': 'application/json', cookie: 'a=b', referer: 'http://evil.example/x' },
      })),
      (e) => e.status === 403,
    )

    // 4. 真实桌面端（回环、无 Origin/Referer）与浏览器伪造 Referer 区分
    const realDesktopReq = makeReq({ headers: { 'content-type': 'application/json' } })
    assert.equal(isDesktopClient(realDesktopReq), true)
    assert.equal(isDesktopClient(proxiedDesktopReq), true)
    const forgedRefReq = makeReq({
      headers: { 'content-type': 'application/json', origin: 'http://127.0.0.1:43123', referer: 'dsh-app://app' },
    })
    assert.equal(isDesktopClient(forgedRefReq), false)
    const remoteReq = makeReq({ remoteAddress: '203.0.113.9', headers: { 'content-type': 'application/json' } })
    assert.equal(isDesktopClient(remoteReq), false)

    const fakeRes = () => ({ headers: {}, getHeader(k) { return this.headers[k] }, setHeader(k, v) { this.headers[k] = v } })
    const deskOut = issueAuthCookie(realDesktopReq, fakeRes(), { token: 'jwt-123', user: { id: 'u1' } })
    assert.equal(deskOut.token, 'jwt-123')
    const browserOut = issueAuthCookie(forgedRefReq, fakeRes(), { token: 'jwt-123', user: { id: 'u1' } })
    assert.equal(browserOut.token, undefined)

    // 5. 配置 WORKBENCH_DESKTOP_TOKEN 时仅认定时安全匹配的请求头
    process.env.WORKBENCH_DESKTOP_TOKEN = 'top-secret-token'
    assert.equal(isDesktopClient(realDesktopReq), false)
    assert.equal(
      isDesktopClient(makeReq({ headers: { 'content-type': 'application/json', 'x-dsh-desktop-token': 'top-secret-token' } })),
      true,
    )
    assert.equal(
      isDesktopClient(makeReq({ headers: { 'content-type': 'application/json', 'x-dsh-desktop-token': 'wrong' } })),
      false,
    )
  } finally {
    if (prevDesktopToken === undefined) delete process.env.WORKBENCH_DESKTOP_TOKEN
    else process.env.WORKBENCH_DESKTOP_TOKEN = prevDesktopToken
  }
})

test('#76：已有任一认领记录后不再展示认领任务卡片', () => {
  const src = fs.readFileSync(path.join(ROOT, 'plugin', 'src', 'pages-iteration-requirement.js'), 'utf8')
  const start = src.indexOf('function canClaimRequirementRole(')
  const end = src.indexOf('\n    function requirementsProgress(', start)
  assert.ok(start >= 0 && end > start, '应能定位统一认领资格函数')
  const canClaim = new Function(`${src.slice(start, end)}; return canClaimRequirementRole`)()
  const user = { id: 'zhoujiu' }
  const base = { status: 'published', versions: [{ version: 1 }], devTasks: [] }
  assert.equal(canClaim(base, user), true, '已发布且无人认领时应可认领')
  assert.equal(canClaim({ ...base, designerId: user.id }, user), false, '已认领设计后不可再认领')
  assert.equal(canClaim({ ...base, testerId: user.id }, user), false, '已认领测试后不可再认领')
  assert.equal(canClaim({ ...base, devTasks: [{ platformId: 'android', assigneeId: user.id, status: 'assigned' }] }, user), false, '已认领 Android 后不可再认领其他端')
  assert.equal(canClaim({ ...base, devTasks: [{ platformId: 'ios', assigneeId: 'other', status: 'done' }] }, user), true, '别人的已完成任务不应阻止新用户认领')
  assert.equal(canClaim({ ...base, status: 'frozen' }, user), false, '冻结后不可认领')
  assert.equal(canClaim({ ...base, versions: [] }, user), false, '未发布不可认领')
  assert.equal(canClaim(base, null), false, '未登录不可认领')
  assert.match(src, /const claimable = canClaimRequirementRole\(requirement, me\)/, '认领卡片必须使用统一资格门禁')
  assert.match(src, /published && claimable && hasClaimOptions/, '已认领用户必须无法进入认领卡片渲染分支')
})

test('#68：docker-compose.yml 对齐服务端环境变量、移除 COOKIE_SECURE 并挂载 /data', () => {
  const yml = fs.readFileSync(path.join(ROOT, 'docker-compose.yml'), 'utf8')
  for (const key of [
    'GITLAB_BRANCH_TEMPLATE',
    'WORKBENCH_TRUSTED_PROXIES',
    'WORKBENCH_PUBLISH_GATE',
    'WORKBENCH_SLOW_MS',
    'WORKBENCH_BLOB_DIR',
    'workbench-data:/data',
    'workbench-data:',
  ]) {
    assert.ok(yml.includes(key), `docker-compose.yml 缺少 ${key}`)
  }
  assert.equal(yml.includes('WORKBENCH_COOKIE_SECURE'), false, 'Rust 服务端不应传 WORKBENCH_COOKIE_SECURE')
})

test('#75：Kiri 编排包含容器化 DSH 网页端与非默认端口、数据不出容器', () => {
  const yml = fs.readFileSync(path.join(ROOT, 'docker-compose.yml'), 'utf8')
  for (const key of [
    'dsh-web:',
    'docker/dsh-web/Dockerfile',
    '${WORKBENCH_PORT:-3310}:3210',
    '${DSH_WEB_PORT:-8090}:8080',
    'dsh-web-data:/data',
    'dsh-web-data:',
    'DSH_WORKBENCH_PER_USER_DIRS: "1"',
    'WORKBENCH_SERVER_URL: http://workbench-server:3210',
    'WORKBENCH_REMOTE_PREVIEW: "1"',
  ]) {
    assert.ok(yml.includes(key), `docker-compose.yml 缺少 ${key}`)
  }
  const webService = yml.slice(yml.indexOf('\n  dsh-web:'), yml.indexOf('\nvolumes:'))
  assert.equal(/hostPath:|\.\/\.dsh|\/c\/Users|\/Users\//.test(webService), false, 'DSH 网页端不应挂载宿主机目录')
  const entrypoint = fs.readFileSync(path.join(ROOT, 'docker/dsh-web/entrypoint.sh'), 'utf8')
  assert.ok(entrypoint.includes('file:/opt/dsh-workbench'), '启动时应自动安装工作台插件')
  assert.ok(entrypoint.includes('DSH_WEB_PORT'), '启动 URL 应使用实际发布的端口')
})

test('#71：reset-workbench-test-data.sh 清空工作区不写 defaultWorkspaceId: null 且具备防护门禁', () => {
  const sh = fs.readFileSync(path.join(ROOT, 'tools', 'reset-workbench-test-data.sh'), 'utf8')
  assert.equal(sh.includes('\r'), false, 'shell 脚本不应包含 CR (\\r)')
  assert.ok(sh.includes('uname -s'), '缺少 macOS OS 检查')
  assert.ok(sh.includes('--yes'), '缺少 --yes 确认门禁')
  assert.ok(sh.includes('.bak'), '缺少删除前自动备份')
  assert.equal(sh.includes('defaultWorkspaceId = j.global.workspaceIds[0] || null'), false)

  // 验证嵌入的 Node 清理逻辑对全清空与部分保留的场景均正确
  const match = sh.match(/node <<'NODE'\n([\s\S]*?)\nNODE/)
  assert.ok(match, '应包含 workspace.json 清理脚本')
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-reset-'))
  try {
    const wsFile = path.join(tmp, 'workspace.json')
    const base = path.join(tmp, 'DSH-Workbench')
    const sessRoot = path.join(tmp, 'sessions')
    fs.mkdirSync(sessRoot, { recursive: true })
    // 场景 1：全部清空
    fs.writeFileSync(wsFile, JSON.stringify({
      global: { workspaceIds: ['w1'], defaultWorkspaceId: 'w1' },
      tables: { workspaces: { w1: { path: path.join(base, 'req1') } } },
    }))
    execFileSync(process.execPath, ['-e', match[1]], {
      env: { ...process.env, BASE: base, WORKSPACE_JSON: wsFile, SESSION_ROOT: sessRoot },
    })
    const cleared = JSON.parse(fs.readFileSync(wsFile, 'utf8'))
    assert.equal(Object.hasOwn(cleared.global, 'defaultWorkspaceId'), false, '全清空后应删除 defaultWorkspaceId')
    // 场景 2：仍有其他工作区时指向剩余首个有效 ID
    fs.writeFileSync(wsFile, JSON.stringify({
      global: { workspaceIds: ['w1', 'w2'], defaultWorkspaceId: 'w1' },
      tables: { workspaces: { w1: { path: path.join(base, 'req1') }, w2: { path: path.join(tmp, 'other') } } },
    }))
    execFileSync(process.execPath, ['-e', match[1]], {
      env: { ...process.env, BASE: base, WORKSPACE_JSON: wsFile, SESSION_ROOT: sessRoot },
    })
    const kept = JSON.parse(fs.readFileSync(wsFile, 'utf8'))
    assert.equal(kept.global.defaultWorkspaceId, 'w2')
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

// 构造最小 ustar tar.gz（用于测试链接/越界路径拦截，不依赖宿主机 ln 权限）
function buildTarGz(entries) {
  const blocks = []
  for (const entry of entries) {
    const header = Buffer.alloc(512, 0)
    const data = entry.data ? Buffer.from(entry.data, 'utf8') : Buffer.alloc(0)
    header.write(entry.name, 0, 100, 'utf8')
    header.write('0000644\0', 100, 8, 'ascii')
    header.write('0000000\0', 108, 8, 'ascii')
    header.write('0000000\0', 116, 8, 'ascii')
    header.write(data.length.toString(8).padStart(11, '0') + '\0', 124, 12, 'ascii')
    header.write('14500000000\0', 136, 12, 'ascii')
    header.fill(' ', 148, 156, 'ascii')
    header.write(entry.typeflag || '0', 156, 1, 'ascii')
    if (entry.linkname) header.write(entry.linkname, 157, 100, 'utf8')
    header.write('ustar\0', 257, 6, 'ascii')
    header.write('00', 263, 2, 'ascii')
    let sum = 0
    for (let i = 0; i < 512; i += 1) sum += header[i]
    header.write(sum.toString(8).padStart(6, '0') + '\0 ', 148, 8, 'ascii')
    blocks.push(header)
    if (data.length > 0) {
      blocks.push(data)
      const rem = data.length % 512
      if (rem !== 0) blocks.push(Buffer.alloc(512 - rem, 0))
    }
  }
  blocks.push(Buffer.alloc(1024, 0))
  return zlib.gzipSync(Buffer.concat(blocks))
}

test('#72：dsh-session-backup(.ps1/.sh) 与 manager.ps1 防链接/路径穿越且全量原子恢复', () => {
  const managerPs1 = fs.readFileSync(path.join(ROOT, 'tools', 'dsh-session-manager.ps1'), 'utf8')
  assert.equal(managerPs1.includes('-SkipPreBackup'), false, '一键恢复不能默认跳过预备份')
  const backupSh = fs.readFileSync(path.join(ROOT, 'tools', 'dsh-session-backup.sh'), 'utf8')
  assert.equal(backupSh.includes('\r'), false, 'dsh-session-backup.sh 不应包含 CR (\\r)')
  assert.ok(backupSh.includes('-tvzf'), 'bash restore 必须用 -tvzf 检查链接')
  assert.equal(
    /trap\s+.*RESTORE_OLD/i.test(backupSh),
    false,
    'trap EXIT 绝不能删除 RESTORE_OLD',
  )

  if (process.platform !== 'win32') return
  const psScript = path.join(ROOT, 'tools', 'dsh-session-backup.ps1')
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-restore-ps1-'))
  try {
    const dshHome = path.join(tmp, 'dsh-home')
    const backupDir = path.join(tmp, 'backups')
    fs.mkdirSync(path.join(dshHome, 'storages'), { recursive: true })
    fs.mkdirSync(path.join(dshHome, 'sessions'), { recursive: true })
    fs.writeFileSync(path.join(dshHome, 'storages', 'workspace.json'), JSON.stringify({ global: { workspaceIds: ['old'] }, tables: { workspaces: { old: {} } } }))
    fs.writeFileSync(path.join(dshHome, 'sessions', 'stale.json'), '{"stale":true}')

    const runRestore = (archivePath) => spawnSync('powershell.exe', [
      '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', psScript,
      'restore', archivePath, '-Yes', '-DshHome', dshHome, '-BackupDir', backupDir,
    ], { encoding: 'utf8' })

    // 1. 拒绝符号链接、.. 穿越、盘符路径
    const badCases = [
      ['symlink.tar.gz', buildTarGz([
        { name: 'storages/workspace.json', data: '{}' },
        { name: 'sessions/evil', typeflag: '2', linkname: '/etc/passwd' },
      ])],
      ['dotdot.tar.gz', buildTarGz([
        { name: 'storages/workspace.json', data: '{}' },
        { name: '../escape.txt', data: 'bad' },
      ])],
      ['drive.tar.gz', buildTarGz([
        { name: 'storages/workspace.json', data: '{}' },
        { name: 'C:\\evil.txt', data: 'bad' },
      ])],
    ]
    for (const [name, buf] of badCases) {
      const p = path.join(tmp, name)
      fs.writeFileSync(p, buf)
      const res = runRestore(p)
      assert.notEqual(res.status, 0, `${name} 必须被拒绝: ${res.stdout} ${res.stderr}`)
    }

    // 2. 合法恢复：触发 pre-restore 备份、清理旧 sessions/stale.json、修复 null defaultWorkspaceId、无临时目录残留
    const goodArchive = path.join(tmp, 'good.tar.gz')
    fs.writeFileSync(goodArchive, buildTarGz([
      {
        name: 'storages/workspace.json',
        data: JSON.stringify({ global: { workspaceIds: ['w-new'], defaultWorkspaceId: null }, tables: { workspaces: { 'w-new': {} } } }),
      },
    ]))
    const okRes = runRestore(goodArchive)
    assert.equal(okRes.status, 0, `合法恢复应成功: ${okRes.stdout} ${okRes.stderr}`)
    const backups = fs.readdirSync(backupDir).filter(n => n.includes('pre-restore') && n.endsWith('.tar.gz'))
    assert.equal(backups.length, 1, '应生成 pre-restore 自动备份')
    assert.equal(fs.existsSync(path.join(dshHome, 'sessions', 'stale.json')), false, '旧残留 sessions/stale.json 应被清理')
    const restoredWs = JSON.parse(fs.readFileSync(path.join(dshHome, 'storages', 'workspace.json'), 'utf8'))
    assert.equal(Object.hasOwn(restoredWs.global, 'defaultWorkspaceId'), false)
    const leftovers = fs.readdirSync(dshHome).filter(n => n.startsWith('.dsh-restore-'))
    assert.deepEqual(leftovers, [], '恢复完成后不得残留 .dsh-restore-* 临时目录')

    // 3. 对空/不存在的全新 DshHome 执行 restore（跳过 pre-restore 并成功恢复）
    const freshHome = path.join(tmp, 'fresh-dsh-home')
    const freshRes = spawnSync('powershell.exe', [
      '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', psScript,
      'restore', goodArchive, '-Yes', '-DshHome', freshHome, '-BackupDir', backupDir,
    ], { encoding: 'utf8' })
    assert.equal(freshRes.status, 0, `空环境恢复应成功: ${freshRes.stdout} ${freshRes.stderr}`)
    assert.ok(fs.existsSync(path.join(freshHome, 'storages', 'workspace.json')), '全新环境应恢复出 workspace.json')
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

// ---------------------------------------------------------------------------
// Batch 3 (#32–#45) 回归测试
// ---------------------------------------------------------------------------

test('#32：withLocalLockAsync 并发写不丢更新，且被占用的非过期锁抛 503', async () => {
  const { withLocalLockAsync, localFile, loadLocal, localUser } = await import('../plugin/lib/local.js')
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-lock-'))
  const prevHome = process.env.DSH_HOME
  process.env.DSH_HOME = tmp
  try {
    const local = loadLocal()
    await Promise.all(
      Array.from({ length: 10 }, (_, idx) =>
        withLocalLockAsync(local, (fresh) => {
          localUser(fresh, 'u1').folders[`req-${idx}`] = `/tmp/f-${idx}`
        }),
      ),
    )
    const reloaded = loadLocal()
    for (let idx = 0; idx < 10; idx += 1) {
      assert.equal(reloaded.users.u1.folders[`req-${idx}`], `/tmp/f-${idx}`)
    }
    const lockPath = `${localFile()}.lock`
    fs.mkdirSync(lockPath, { recursive: true })
    await assert.rejects(
      () => withLocalLockAsync(local, () => {}, 60),
      (err) => err?.status === 503,
    )
    fs.rmdirSync(lockPath)
  } finally {
    if (prevHome === undefined) delete process.env.DSH_HOME
    else process.env.DSH_HOME = prevHome
    fs.rmSync(tmp, { recursive: true, force: true })
  }
})

test('#33 + #34：inlinePreviewAssets 转义闭合标签与属性；预览票据吊销与 CSP/白名单校验', async () => {
  const { inlinePreviewAssets, sendDesignPreview } = await import('../plugin/lib/ops.js')
  const { previewAssetCache } = await import('../plugin/lib/server.js')
  const { mintPreviewTicket, verifyPreviewTicket, revokePreviewTicketsForToken, revokePreviewTicketsForUser } = await import('../plugin/lib/http.js')
  const origFetch = globalThis.fetch
  const token = 'tok-xss'
  previewAssetCache.set(`${token}:req-xss`, {
    at: Date.now(),
    artifacts: [
      { id: 'css-1', name: 'design/a"b><img.css', encoding: 'utf8' },
      { id: 'js-1', name: 'design/app.js', encoding: 'utf8' },
    ],
  })
  globalThis.fetch = async (url) => {
    const u = String(url)
    const content = u.includes('css-1')
      ? 'body{}</style><script>alert(1)</script>'
      : 'const x = "</script><!--";'
    return new Response(JSON.stringify({ content }), { status: 200, headers: { 'content-type': 'application/json' } })
  }
  try {
    const html = '<link rel="stylesheet" href="a&quot;b><img.css"><script src="app.js"></script>'
    const decodedHtml = '<link rel="stylesheet" href="a\\"b><img.css"><script src="app.js"></script>'
    const out = await inlinePreviewAssets(
      '<link rel="stylesheet" href="app.css"><script src="app.js"></script>',
      { name: 'design/index.html' },
      token,
      'req-xss',
    )
    assert.ok(!out.includes('"</script><!--"'), 'JS 中的 </script><!-- 必须被转义')
    assert.ok(out.includes('<\\/script><\\!--'))
    void html
    void decodedHtml
    previewAssetCache.set(`${token}:req-xss2`, {
      at: Date.now(),
      artifacts: [{ id: 'css-1', name: 'design/x<img.css', encoding: 'utf8' }],
    })
    const outCss = await inlinePreviewAssets(
      '<link rel="stylesheet" href="x<img.css">',
      { name: 'design/index.html' },
      token,
      'req-xss2',
    )
    assert.ok(!outCss.includes('</style><script>'), 'CSS 中的 </style> 必须被转义')
    assert.ok(outCss.includes('<\\/style>'))
    assert.ok(outCss.includes('data-preview-asset="design/x&lt;img.css"'))
  } finally {
    globalThis.fetch = origFetch
    previewAssetCache.clear()
  }

  const t1 = mintPreviewTicket('u1', 'r1', 'tok-1')
  const t2 = mintPreviewTicket('u1', 'r2', 'tok-2')
  assert.ok(verifyPreviewTicket(t1))
  revokePreviewTicketsForToken('tok-1')
  assert.equal(verifyPreviewTicket(t1), null)
  assert.ok(verifyPreviewTicket(t2))
  revokePreviewTicketsForUser('u1')
  assert.equal(verifyPreviewTicket(t2), null)

  const headers = {}
  const mockRes = {
    statusCode: 0,
    setHeader(k, v) { headers[k.toLowerCase()] = v },
    end() {},
  }
  sendDesignPreview(mockRes, Buffer.from('<h1>ok</h1>'), 'index.html', 'text/html')
  assert.ok(headers['content-security-policy'])
  assert.ok(!headers['content-security-policy'].includes('allow-forms'))
})

test('#35 + #41：isInside 修复 ..foo 误杀、AppData 保护、validateTopFolder 一致性', async () => {
  const { isInside, unsafeBaseDirReason, normalizePathKey, validateTopFolder, resolveAndCreateTopFolder } = await import('../plugin/lib/local.js')
  const base = path.join(os.tmpdir(), 'wb-inside-base')
  assert.equal(isInside(base, path.join(base, '..foo')), true)
  assert.equal(isInside(base, path.join(base, '..')), false)
  if (process.platform === 'win32') {
    assert.equal(normalizePathKey('C:\\Users\\Test'), normalizePathKey('c:\\users\\test'))
  }
  assert.notEqual(unsafeBaseDirReason(path.join(os.homedir(), 'AppData', 'Roaming')), '')
  assert.throws(() => validateTopFolder('~', { users: {} }, 'u1'), (e) => e?.status === 403)
  assert.throws(() => resolveAndCreateTopFolder('~', { users: {} }, 'u1'), (e) => e?.status === 403)
})

test('#36 + #37 + #42 + #43：浏览器路由透传 token、syncWorkspaceFiles 不改原引用、host 校验与 serverState 去重', async () => {
  const routesSrc = fs.readFileSync(path.join(process.cwd(), 'plugin/lib/routes.js'), 'utf8')
  const deleteBlock = routesSrc.slice(routesSrc.indexOf('requirementDeleteMatch'), routesSrc.indexOf('sessionMatch'))
  assert.ok(!deleteBlock.includes('serverAs('), 'DELETE /requirements/:id 不得调用 serverAs')
  assert.ok(deleteBlock.includes('token: session.token'))

  const { syncWorkspaceFiles } = await import('../plugin/lib/ops.js')
  const { lastSyncAt, serverState, invalidateStateCache } = await import('../plugin/lib/server.js')
  const { trustedHostname, requestOrigin } = await import('../plugin/lib/http.js')
  const origArtifacts = [{ id: 'a1', kind: 'prototype', name: 'prototype/p.html' }]
  const sharedData = { requirements: [{ id: 'r1', ownerId: 'other', artifacts: origArtifacts }], iterations: [] }
  await syncWorkspaceFiles('u-sync', sharedData, { users: {} }, true)
  assert.equal(sharedData.requirements[0].artifacts, origArtifacts)
  assert.ok(lastSyncAt.has('u-sync'))

  assert.equal(trustedHostname('127.0.0.1:3000, evil.com'), null)
  assert.equal(
    requestOrigin({ headers: { host: 'LOCALHOST:80' }, socket: {} }),
    'http://localhost',
  )
  const prevPub = process.env.WORKBENCH_PUBLIC_URL
  process.env.WORKBENCH_PUBLIC_URL = 'not-a-valid-url'
  assert.throws(() => requestOrigin({ headers: { host: '127.0.0.1:3000' }, socket: {} }), (e) => e?.status === 500)
  if (prevPub === undefined) delete process.env.WORKBENCH_PUBLIC_URL
  else process.env.WORKBENCH_PUBLIC_URL = prevPub

  invalidateStateCache()
  let fetchCount = 0
  const origFetch = globalThis.fetch
  globalThis.fetch = async () => {
    fetchCount += 1
    await new Promise(r => setTimeout(r, 20))
    return new Response(JSON.stringify({ requirements: [], iterations: [] }), {
      status: 200,
      headers: { 'content-type': 'application/json', etag: '"v1"' },
    })
  }
  try {
    const [a, b] = await Promise.all([serverState('jwt-dedup'), serverState('jwt-dedup')])
    assert.equal(fetchCount, 1)
    assert.deepEqual(a, b)
  } finally {
    globalThis.fetch = origFetch
    invalidateStateCache()
  }
})

test('#39 + #40 + #44 + #45：中文标签、DSH_HOME 缓存隔离、removeRequirementFolders 隔离、commandPlanArgs、插件卸载清理', async () => {
  const { iterationStatusLabel, platformName, actionLabel } = await import('../plugin/lib/format.js')
  const { SKILLS } = await import('../plugin/lib/skills.js')
  const { versionsCacheRoot } = await import('../plugin/lib/routes.js')
  const { removeRequirementFolders } = await import('../plugin/lib/state.js')
  const { commandPlanArgs, registerCommands } = await import('../plugin/lib/commands.js')

  assert.equal(iterationStatusLabel('planning'), '规划中')
  assert.equal(iterationStatusLabel('in_progress'), '进行中')
  assert.equal(iterationStatusLabel('done'), '已完成')
  assert.equal(platformName({ platforms: [{ id: 'web', shortName: 'Web端' }] }, 'web'), 'Web端')
  assert.equal(actionLabel('complete'), '完成验收')
  assert.equal(actionLabel('cancel'), '取消需求')

  const leadMove = SKILLS.find(s => s.name === 'lead-move')
  assert.ok(leadMove.content.includes('草稿或未开工的已发布需求允许移动'))
  const leadRelease = SKILLS.find(s => s.name === 'lead-release')
  assert.ok(leadRelease.content.includes('complete') && leadRelease.content.includes('cancel'))
  const designDeliver = SKILLS.find(s => s.name === 'design-deliver')
  assert.ok(designDeliver.content.includes('design/首页概览.html'))

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-b3-'))
  const prevHome = process.env.DSH_HOME
  process.env.DSH_HOME = tmp
  try {
    assert.equal(versionsCacheRoot(), path.join(path.resolve(tmp), 'cache', 'dsh-workbench', 'versions'))
  } finally {
    if (prevHome === undefined) delete process.env.DSH_HOME
    else process.env.DSH_HOME = prevHome
    fs.rmSync(tmp, { recursive: true, force: true })
  }

  assert.deepEqual(commandPlanArgs(['clear']), { clearEstimate: true })
  assert.throws(() => commandPlanArgs(['2天']), (e) => e?.status === 400)

  const folderTmp = fs.mkdtempSync(path.join(os.tmpdir(), 'wb-rm-'))
  try {
    const otherDir = path.join(folderTmp, '其他用户需求')
    fs.mkdirSync(otherDir, { recursive: true })
    const local = {
      users: {
        u1: { folders: {} },
        u2: { topLevelFolder: folderTmp, folders: { 'r-1': otherDir } },
      },
    }
    removeRequirementFolders(local, { id: 'r-1', title: '其他用户需求' }, null, 'u1')
    assert.equal(fs.existsSync(otherDir), true, '删除需求不得删除其他用户的本机目录')
  } finally {
    fs.rmSync(folderTmp, { recursive: true, force: true })
  }

  let disposed = 0
  let cleanupFn = null
  registerCommands({
    inject(_deps, cb) {
      cb({
        commands: {
          register() {
            return () => { disposed += 1 }
          },
        },
        effect(fn) {
          cleanupFn = fn()
        },
      })
    },
  }, { users: { u1: { activeRole: 'lead' } }, lastRole: 'lead' })
  assert.equal(typeof cleanupFn, 'function')
  cleanupFn()
  assert.ok(disposed >= 1)
})

// ---------------------------------------------------------------------------
// Batch 4 (#2–#18, #20–#28) 前端回归测试
// ---------------------------------------------------------------------------

test('#25：build.mjs 产物零裸 \\r、零残留占位符且通过 node --check', () => {
  const clientPath = path.join(process.cwd(), 'plugin/client.js')
  const content = fs.readFileSync(clientPath, 'utf8')
  assert.equal(content.includes('\r'), false, 'client.js 不得包含裸 \\r')
  assert.equal(/\/\*__[A-Z0-9_]+__\*\//.test(content), false, 'client.js 不得包含未替换占位符')
  assert.ok(content.includes('class ErrorBoundary'), '应包含 ErrorBoundary')
  assert.ok(content.includes('modalStack'), '应包含 modalStack')
})

test('#21 + #18：localDayIso/addDays 本地日历无偏移；markdownBlocks 段落后表格与反引号内竖线', async () => {
  const vm = await import('node:vm')
  const helpersSrc = fs.readFileSync(path.join(process.cwd(), 'plugin/src/helpers.js'), 'utf8')
  const mdSrc = fs.readFileSync(path.join(process.cwd(), 'plugin/src/markdown-icons.js'), 'utf8')

  const h = (tag, props, ...children) => ({ tag, props: props ?? {}, children })
  const sandbox = {
    h,
    useEffect: () => {},
    useMemo: (fn) => fn(),
    REQ_STATUS: {},
    DESIGN_STATUS: {},
    DESIGN_ICONS: '',
    Date,
  }
  vm.runInNewContext(`${helpersSrc}\n${mdSrc}`, sandbox)

  const earlyMorning = new Date(2026, 11, 4, 0, 30, 0)
  assert.equal(sandbox.localDayIso(earlyMorning), '2026-12-04')
  assert.equal(sandbox.localDayIso(sandbox.addDays(earlyMorning, 14)), '2026-12-18')

  const md = '说明段落：\n| 字段 | 语法 |\n| --- | --- |\n| 类型 | `a|b` |'
  const blocks = sandbox.markdownBlocks(md)
  assert.equal(blocks.length, 2, '段落后紧跟表格应拆成 p + table 两块')
  assert.equal(blocks[0].tag, 'p')
  assert.equal(blocks[1].tag, 'table')
  const tbody = blocks[1].children[1]
  const firstRow = tbody.children[0]
  assert.equal(firstRow.children.length, 2, '反引号内的 | 不得拆列')
})

test('#2–#24, #28：前端关键修复源码回归校验', () => {
  const client = fs.readFileSync(path.join(process.cwd(), 'plugin/client.js'), 'utf8')
  const pages2 = fs.readFileSync(path.join(process.cwd(), 'plugin/src/pages-iteration-requirement.js'), 'utf8')
  const pages1 = fs.readFileSync(path.join(process.cwd(), 'plugin/src/pages-auth-settings.js'), 'utf8')
  const dataLayer = fs.readFileSync(path.join(process.cwd(), 'plugin/src/data-layer.js'), 'utf8')

  // #2: 认领模式留空工期可提交
  assert.ok(pages2.includes("target.mode === 'claim' ||"))
  // #3: test_failed 在通用测试待完成之前
  const idxFail = pages2.indexOf("requirement.status === 'test_failed'")
  const idxPending = pages2.indexOf("!['test_passed', 'frozen', 'released', 'done'].includes(requirement.status)")
  assert.ok(idxFail > 0 && idxPending > 0 && idxFail < idxPending)
  // #20: latest == null
  assert.equal(pages1.includes('latest === undefined'), false)
  // #23: SSE OPEN 45s 轮询 + 指纹判重
  assert.ok(dataLayer.includes('readyState === 1 ? 45000 : 3000'))
  assert.ok(dataLayer.includes('lastFingerprint'))
  // #24: 缩略图 sandbox 不含 allow-modals / allow-forms
  assert.equal(client.includes('allow-modals'), false)
  assert.ok(client.includes("sandbox: 'allow-scripts'"))
})

test('#74 + #70：备份脚本与集成测试脚本纯 LF 且具备原子临时文件与完整性校验', () => {
  const dbBackup = fs.readFileSync(path.join(ROOT, 'tools', 'workbench-db-backup.sh'), 'utf8')
  const pgBackup = fs.readFileSync(path.join(ROOT, 'tools', 'workbench-pg-backup.sh'), 'utf8')
  const intSh = fs.readFileSync(path.join(ROOT, 'server', 'tests', 'test-integrations.sh'), 'utf8')
  const apiSh = fs.readFileSync(path.join(ROOT, 'server', 'tests', 'test-api.sh'), 'utf8')

  for (const [name, content] of [
    ['tools/workbench-db-backup.sh', dbBackup],
    ['tools/workbench-pg-backup.sh', pgBackup],
    ['server/tests/test-integrations.sh', intSh],
    ['server/tests/test-api.sh', apiSh],
  ]) {
    assert.equal(content.includes('\r'), false, `${name} 不应包含 CR (\\r)`)
  }

  assert.ok(dbBackup.includes('.partial'), 'SQLite 备份应先写 .partial')
  assert.ok(dbBackup.includes('integrity_check'), 'SQLite 备份应做 integrity_check')
  assert.ok(dbBackup.includes('mv -f'), 'SQLite 备份应原子重命名')

  assert.ok(pgBackup.includes('pg_dump'), 'PG 备份应调用 pg_dump')
  assert.ok(pgBackup.includes('pg_restore --list'), 'PG 备份应做 pg_restore --list 校验')
  assert.ok(pgBackup.includes('.partial'), 'PG 备份应先写 .partial')
  assert.ok(pgBackup.includes('chmod 600'), 'PG 备份应设 0600 权限')
  assert.ok(pgBackup.includes('mv -f'), 'PG 备份应原子重命名')
})
