#!/usr/bin/env node
// DSH host BFF 回归测试：同源 Cookie、身份转发、本地文件夹校验、代理白名单。
// 依赖已构建的 server/target/debug/dsh-workbench-server；会启动临时 Rust 服务端。
import { execFileSync, spawn } from 'node:child_process'
import fs from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const BIN = process.env.BIN ?? path.join(
  ROOT,
  'server',
  'target',
  'debug',
  process.platform === 'win32' ? 'dsh-workbench-server.exe' : 'dsh-workbench-server',
)
const PORT = Number(process.env.HOST_TEST_PORT ?? 3213)
const BASE = `http://127.0.0.1:${PORT}`
const TMP = fs.mkdtempSync(path.join(os.tmpdir(), 'dsh-workbench-bff-'))
const DB = path.join(TMP, 'workbench.db')
const DSH_HOME = path.join(TMP, 'dsh')
const WORKBENCH_BASE = path.join(TMP, 'workbench')
const LOG = path.join(TMP, 'server.log')

let pass = 0
let fail = 0
let serverChild = null
let bff = null
let logFd = null

function ok(label) {
  pass += 1
  console.log(`  ✓ ${label}`)
}

function bad(label, detail = '') {
  fail += 1
  console.error(`  ✗ ${label}${detail ? `：${detail}` : ''}`)
}

function check(label, condition, detail = '') {
  if (condition) ok(label)
  else bad(label, detail)
}

function jsonFetch(pathname, options = {}) {
  return new Promise((resolve, reject) => {
    const url = new URL(pathname, bff.base)
    const body = options.body === undefined ? null : JSON.stringify(options.body)
    const headers = { ...(options.headers ?? {}) }
    if (body !== null) {
      headers['content-type'] = 'application/json'
      headers['content-length'] = Buffer.byteLength(body)
    }
    if (options.cookie) headers.cookie = options.cookie
    const req = http.request({
      host: url.hostname,
      port: url.port,
      path: url.pathname + url.search,
      method: options.method ?? 'GET',
      headers,
    }, (res) => {
      const chunks = []
      res.on('data', (chunk) => chunks.push(chunk))
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8')
        let data = null
        try { data = JSON.parse(text) } catch { data = null }
        const rawCookies = res.headers['set-cookie'] ?? []
        const cookies = Array.isArray(rawCookies) ? rawCookies : [rawCookies]
        const auth = cookies.find((item) => item.startsWith('dsh-workbench-auth='))
        resolve({
          status: res.statusCode,
          headers: res.headers,
          data,
          text,
          cookie: auth ? auth.split(';')[0] : null,
          setCookie: auth ?? '',
        })
      })
    })
    req.on('error', reject)
    if (body !== null) req.write(body)
    req.end()
  })
}

async function waitForServer() {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    try {
      const response = await fetch(`${BASE}/health`, { signal: AbortSignal.timeout(1000) })
      if (response.ok) return
    } catch { /* retry */ }
    await new Promise((resolve) => setTimeout(resolve, 250))
  }
  throw new Error(`临时服务端未就绪，日志：${fs.readFileSync(LOG, 'utf8')}`)
}

async function stopServer() {
  if (serverChild === null) return
  serverChild.kill('SIGTERM')
  await new Promise((resolve) => {
    const timer = setTimeout(resolve, 3000)
    serverChild.once('exit', () => { clearTimeout(timer); resolve() })
  })
  serverChild = null
}

try {
  fs.mkdirSync(WORKBENCH_BASE, { recursive: true })
  logFd = fs.openSync(LOG, 'w')
  serverChild = spawn(BIN, [], {
    env: {
      ...process.env,
      APP_ENV: 'development',
      PORT: String(PORT),
      DATABASE_PATH: DB,
      WORKBENCH_BIND_ADDR: '127.0.0.1',
    },
    stdio: ['ignore', logFd, logFd],
  })
  await waitForServer()

  process.env.DSH_HOME = DSH_HOME
  process.env.DSH_WORKBENCH_BASE = WORKBENCH_BASE
  // 模拟 Kiri 容器经非回环地址转发进来的 BFF 请求。
  process.env.WORKBENCH_ALLOW_REMOTE_BFF = '1'
  process.env.DSH_WORKBENCH_PER_USER_DIRS = '1'
  process.env.WORKBENCH_SERVER_URL = BASE
  process.env.WORKBENCH_INTERNAL_TOKEN = 'dsh-workbench-poc-internal-token'

  const mod = await import('../plugin/index.js')
  const local = mod.__test.loadLocal()
  const handler = mod.__test.makeRoute(local)
  const server = http.createServer((req, res) => {
    if (req.headers['x-workbench-test-remote'] === '1') {
      // 仅让指定请求模拟容器转发；其余请求保留真实回环对端，覆盖桌面端分支。
      Object.defineProperty(req, 'socket', { value: { remoteAddress: '172.17.0.4' }, configurable: true })
    }
    handler(req, res)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  bff = { server, base: `http://127.0.0.1:${server.address().port}` }

  console.log('== 健康与公开接口 ==')
  const health = await jsonFetch('/dsh-workbench/api/health')
  check('健康检查返回 200', health.status === 200, `HTTP ${health.status}`)
  check('健康检查不泄漏本机路径与密钥', !/localFile|baseDir|internalToken/i.test(health.text), health.text)

  const config = await jsonFetch('/dsh-workbench/api/auth/config')
  check('mock 登录配置可读取', config.status === 200 && config.data?.provider === 'mock')
  check('远端请求仍保留 Mock 测试用户名单', Array.isArray(config.data?.mock?.users) && config.data.mock.users.length === 8, JSON.stringify(config.data))
  check('远端配置不暴露本机目录', config.data?.defaultBaseDir === undefined, JSON.stringify(config.data))
  check('公开配置不含服务端密钥', !/secret|token/i.test(JSON.stringify(config.data ?? {})), JSON.stringify(config.data))

  console.log('== 登录与 Cookie ==')
  const anonymous = await jsonFetch('/dsh-workbench/api/state')
  check('未登录访问 state 返回 401', anonymous.status === 401, `HTTP ${anonymous.status}`)

  const browserLoginHeaders = { origin: bff.base, 'sec-fetch-site': 'same-origin' }
  const lisiLogin = await jsonFetch('/dsh-workbench/api/auth/mock', { method: 'POST', headers: browserLoginHeaders, body: { userId: 'lisi' } })
  check('mock 登录成功', lisiLogin.status === 200 && lisiLogin.data?.user?.id === 'lisi', lisiLogin.text)
  check('登录 Cookie 为 HttpOnly + SameSite=Lax', /HttpOnly/.test(lisiLogin.setCookie) && /SameSite=Lax/.test(lisiLogin.setCookie), lisiLogin.setCookie)
  check('浏览器登录响应不回传 JWT', lisiLogin.data?.token === undefined, lisiLogin.text)
  const desktopLogin = await jsonFetch('/dsh-workbench/api/auth/mock', { method: 'POST', body: { userId: 'lisi' } })
  check('桌面端登录响应带回 JWT', typeof desktopLogin.data?.token === 'string' && desktopLogin.data.token !== '', desktopLogin.text)
  const nullOriginLogin = await jsonFetch('/dsh-workbench/api/auth/mock', {
    method: 'POST',
    headers: { origin: 'null' },
    body: { userId: 'lisi' },
  })
  check('Origin: null 被拒绝且不返回 JWT', nullOriginLogin.status === 403 && nullOriginLogin.data?.token === undefined, nullOriginLogin.text)
  const forgedRefererLogin = await jsonFetch('/dsh-workbench/api/auth/mock', {
    method: 'POST',
    headers: { origin: bff.base, referer: 'dsh-app://app' },
    body: { userId: 'lisi' },
  })
  check('伪造 Referer 不返回明文 JWT', forgedRefererLogin.status === 200 && forgedRefererLogin.data?.token === undefined, forgedRefererLogin.text)
  const lisiCookie = lisiLogin.cookie

  const lisiState = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  check('登录后 state 返回 200', lisiState.status === 200, `HTTP ${lisiState.status}`)
  check('state 使用当前用户独立顶级文件夹', lisiState.data?.baseDir === path.join(WORKBENCH_BASE, 'lisi'), lisiState.data?.baseDir)
  const requirements = lisiState.data?.requirements ?? []
  check('需求带当前用户本机目录', requirements.length > 0 && requirements.every((item) => String(item.folderPath).startsWith(path.join(WORKBENCH_BASE, 'lisi'))))

  console.log('== 多人顶级目录隔离 ==')
  const wangwuLogin = await jsonFetch('/dsh-workbench/api/auth/mock', { method: 'POST', headers: browserLoginHeaders, body: { userId: 'wangwu' } })
  const wangwuState = await jsonFetch('/dsh-workbench/api/state', { cookie: wangwuLogin.cookie })
  check('不同用户拥有不同顶级目录', lisiState.data?.baseDir !== wangwuState.data?.baseDir, `${lisiState.data?.baseDir} / ${wangwuState.data?.baseDir}`)
  check('每个目录按用户 id 命名', path.basename(String(wangwuState.data?.baseDir ?? '')) === 'wangwu', wangwuState.data?.baseDir)

  console.log('== 会话认领与防串号 ==')
  const sessionId = `bff-test-${Date.now()}`
  const unboundClaim = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST', cookie: lisiCookie, body: { sessionId }, headers: { origin: bff.base },
  })
  check('没有工作台记录的会话不能被认领', unboundClaim.status === 404, `HTTP ${unboundClaim.status}`)
  if (process.platform !== 'win32') {
    check('local.json 权限为 600', (fs.statSync(mod.__test.localFile()).mode & 0o777) === 0o600)
  }

  const zhangsanLogin = await jsonFetch('/dsh-workbench/api/auth/mock', { method: 'POST', headers: browserLoginHeaders, body: { userId: 'zhangsan' } })
  const leadCreate = await jsonFetch('/dsh-workbench/api/requirements', {
    method: 'POST', cookie: zhangsanLogin.cookie, headers: browserLoginHeaders, body: { title: '负责人不应能建需求' },
  })
  check('负责人不能新建需求', leadCreate.status === 403, `HTTP ${leadCreate.status}`)
  const productCreate = await jsonFetch('/dsh-workbench/api/requirements', {
    method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders, body: { title: '产品可以新建需求' },
  })
  check('产品可以新建需求', productCreate.status === 201, `HTTP ${productCreate.status}`)
  const productState = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  const createdRequirement = (productState.data?.requirements ?? []).find(item => item.title === '产品可以新建需求')
  check(
    '需求目录按名称命名，不带编号',
    path.basename(String(createdRequirement?.folderPath ?? '')) === '产品可以新建需求',
    createdRequirement?.folderPath ?? '',
  )
  const requirementDir = String(createdRequirement.folderPath)
  fs.mkdirSync(path.join(requirementDir, 'src'), { recursive: true })
  fs.writeFileSync(path.join(requirementDir, '.env'), 'DINGTALK_CLIENT_SECRET=leaked')
  fs.writeFileSync(path.join(requirementDir, 'deploy.pem'), '-----BEGIN PRIVATE KEY-----')
  fs.writeFileSync(path.join(requirementDir, 'src', 'app.js'), 'console.log(1)')
  fs.writeFileSync(path.join(requirementDir, '.gitignore'), 'node_modules/')
  const listRequirementDir = await jsonFetch(
    `/dsh-workbench/api/requirement-files?requirementId=${encodeURIComponent(createdRequirement.id)}&path=`,
    { cookie: lisiCookie },
  )
  const listedNames = (listRequirementDir.data?.entries ?? []).map(entry => entry.name)
  check(
    '代码浏览器不列 dotfile 与密钥文件',
    listRequirementDir.status === 200 && !listedNames.includes('.env') && !listedNames.includes('deploy.pem') && listedNames.includes('src'),
    JSON.stringify(listedNames),
  )
  const readEnv = await jsonFetch(
    `/dsh-workbench/api/requirement-file?requirementId=${encodeURIComponent(createdRequirement.id)}&path=.env`,
    { cookie: lisiCookie },
  )
  check('代码浏览器读不到 .env 明文', readEnv.status === 404, `HTTP ${readEnv.status} ${readEnv.text.slice(0, 80)}`)
  const readPem = await jsonFetch(
    `/dsh-workbench/api/requirement-file?requirementId=${encodeURIComponent(createdRequirement.id)}&path=deploy.pem`,
    { cookie: lisiCookie },
  )
  check('代码浏览器读不到私钥文件', readPem.status === 404, `HTTP ${readPem.status}`)
  const readGit = await jsonFetch(
    `/dsh-workbench/api/requirement-file?requirementId=${encodeURIComponent(createdRequirement.id)}&path=.git/config`,
    { cookie: lisiCookie },
  )
  check('代码浏览器读不到 .git/config', readGit.status === 404, `HTTP ${readGit.status}`)
  const readSource = await jsonFetch(
    `/dsh-workbench/api/requirement-file?requirementId=${encodeURIComponent(createdRequirement.id)}&path=src/app.js`,
    { cookie: lisiCookie },
  )
  check('代码浏览器仍能读普通源码', readSource.status === 200 && readSource.data?.content === 'console.log(1)', readSource.text.slice(0, 80))
  const readGitignore = await jsonFetch(
    `/dsh-workbench/api/requirement-file?requirementId=${encodeURIComponent(createdRequirement.id)}&path=.gitignore`,
    { cookie: lisiCookie },
  )
  check('代码浏览器仍能读 .gitignore', readGitignore.status === 200, `HTTP ${readGitignore.status}`)

  const sessionRoot = path.join(WORKBENCH_BASE, 'lisi', 'ITER-TEST')
  const artifactDir = path.join(sessionRoot, '资料目录')
  fs.mkdirSync(sessionRoot, { recursive: true })
  const sessionRecord = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(createdRequirement.id)}/sessions`, {
    method: 'POST',
    cookie: lisiCookie,
    headers: browserLoginHeaders,
    body: {
      type: 'requirement',
      label: '需求会话',
      dshSessionId: 'bff-dsh-session',
      workspaceId: 'bff-workspace',
      folderPath: sessionRoot,
      requirementFolder: artifactDir,
    },
  })
  check(
    '会话可挂在迭代目录、资料目录单独记录',
    sessionRecord.status === 200
      && sessionRecord.data?.requirement?.folderPath === artifactDir
      && (sessionRecord.data?.requirement?.sessions ?? []).some(item => item.folderPath === sessionRoot),
    sessionRecord.text,
  )
  // 本机校验必须先于服务端创建：越界的目录被拒绝后，服务端不能多出一条孤儿会话记录。
  const sessionsBefore = (sessionRecord.data?.requirement?.sessions ?? []).length
  const escaped = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(createdRequirement.id)}/sessions`, {
    method: 'POST',
    cookie: lisiCookie,
    headers: browserLoginHeaders,
    body: { type: 'requirement', label: '越界会话', dshSessionId: 'bff-escaped-session', folderPath: os.tmpdir() },
  })
  check('越界目录的会话被拒绝', escaped.status === 403, `HTTP ${escaped.status} ${escaped.text.slice(0, 80)}`)
  const afterEscaped = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  const afterEscapedRequirement = (afterEscaped.data?.requirements ?? []).find(item => item.id === createdRequirement.id)
  check(
    '被拒绝的会话不在服务端留下记录',
    (afterEscapedRequirement?.sessions ?? []).length === sessionsBefore,
    `expected ${sessionsBefore} sessions, got ${(afterEscapedRequirement?.sessions ?? []).length}`,
  )
  // 写操作之后 /state 必须立刻反映新数据，不能返回写之前缓存的旧快照。
  check(
    '写操作后 state 立即反映新会话',
    (afterEscapedRequirement?.sessions ?? []).some(item => item.label === '需求会话'),
    JSON.stringify((afterEscapedRequirement?.sessions ?? []).map(item => item.label)),
  )
  const claimOwn = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST', cookie: lisiCookie, body: { sessionId: 'bff-dsh-session' }, headers: { origin: bff.base },
  })
  check('已绑定需求的会话可以认领', claimOwn.status === 200, claimOwn.text)
  const localAfter = JSON.parse(fs.readFileSync(mod.__test.localFile(), 'utf8'))
  check('认领写入本机会话映射', localAfter.users?.lisi?.sessionUsers?.['bff-dsh-session'] === 'lisi')
  const crossClaim = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST', cookie: zhangsanLogin.cookie, body: { sessionId: 'bff-dsh-session' }, headers: { origin: bff.base },
  })
  check('其他账号不能认领已归属会话', crossClaim.status === 403, `HTTP ${crossClaim.status}`)
  const tooLong = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST', cookie: lisiCookie, body: { sessionId: 'x'.repeat(201) }, headers: { origin: bff.base },
  })
  check('超长会话 ID 被拒绝', tooLong.status === 400, `HTTP ${tooLong.status}`)

  console.log('== 会话开场白 ==')
  const greetAnonymous = await jsonFetch('/dsh-workbench/api/session-greeting', {
    method: 'POST', body: { sessionId },
  })
  check('未登录不能写入开场白', greetAnonymous.status === 401, `HTTP ${greetAnonymous.status}`)
  const greetUnmapped = await jsonFetch('/dsh-workbench/api/session-greeting', {
    method: 'POST', cookie: lisiCookie, body: { sessionId: `unmapped-${Date.now()}` }, headers: { origin: bff.base },
  })
  check('未归属当前账号的会话不写开场白', greetUnmapped.status === 403, `HTTP ${greetUnmapped.status}`)
  const greetOffline = await jsonFetch('/dsh-workbench/api/session-greeting', {
    method: 'POST', cookie: lisiCookie, body: { sessionId: 'bff-dsh-session' }, headers: { origin: bff.base },
  })
  check('会话没在 DSH 里打开时不写开场白', greetOffline.status === 409, `HTTP ${greetOffline.status}`)

  console.log('== CSRF 与代理边界 ==')
  const forged = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST', cookie: lisiCookie, body: { sessionId: 'bff-forged' }, headers: { origin: 'http://evil.example' },
  })
  check('跨站写请求被拒绝', forged.status === 403, `HTTP ${forged.status}`)
  const crossSite = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST', cookie: lisiCookie, body: { sessionId: 'bff-cross-site' }, headers: { 'sec-fetch-site': 'cross-site' },
  })
  check('Sec-Fetch-Site 跨站写请求被拒绝', crossSite.status === 403, `HTTP ${crossSite.status}`)
  // 桌面壳转发只剥 origin/cookie/sec-fetch-site，sec-fetch-mode/dest 会透传，
  // 这类请求不能被当成跨站。
  const proxied = await jsonFetch('/dsh-workbench/api/sessions/claim', {
    method: 'POST',
    cookie: lisiCookie,
    body: { sessionId: 'bff-proxied' },
    headers: { 'sec-fetch-mode': 'cors', 'sec-fetch-dest': 'empty' },
  })
  check('桌面壳转发的写请求不被判跨站', proxied.status !== 403, `HTTP ${proxied.status}`)
  const webhook = await jsonFetch('/dsh-workbench/api/webhooks/gitlab', { cookie: lisiCookie })
  check('浏览器代理禁止访问 webhooks', webhook.status === 403, `HTTP ${webhook.status}`)
  const put = await jsonFetch('/dsh-workbench/api/state', { method: 'PUT', cookie: lisiCookie, headers: { origin: bff.base }, body: {} })
  check('代理只允许 GET/HEAD/POST/DELETE', put.status === 405, `HTTP ${put.status}`)
  const remove = await jsonFetch('/dsh-workbench/api/requirements/bff-missing', { method: 'DELETE', cookie: lisiCookie, headers: { origin: bff.base } })
  check('DELETE 会转发到服务端（不存在的需求返回 404）', remove.status === 404, `HTTP ${remove.status}`)

  console.log('== 预览票据 ==')
  const ticketAnonymous = await jsonFetch('/dsh-workbench/api/preview-ticket', {
    method: 'POST', body: { requirementId: 'req-x' },
  })
  check('未登录不能换预览票据', ticketAnonymous.status === 401, `HTTP ${ticketAnonymous.status}`)
  const ticketBad = await jsonFetch('/dsh-workbench/api/preview-ticket', {
    method: 'POST', cookie: lisiCookie, body: {}, headers: { origin: bff.base },
  })
  check('缺少需求 ID 时拒绝换票', ticketBad.status === 400, `HTTP ${ticketBad.status}`)
  const ticketOk = await jsonFetch('/dsh-workbench/api/preview-ticket', {
    method: 'POST', cookie: lisiCookie, body: { requirementId: createdRequirement.id }, headers: { origin: bff.base },
  })
  const ticket = ticketOk.data?.tickets?.[createdRequirement.id]
  check('登录后可按需求换预览票据', ticketOk.status === 200 && typeof ticket === 'string' && ticket.length > 20, ticketOk.text)
  const forgedPreview = await jsonFetch(`/dsh-workbench/api/design-preview?requirementId=${encodeURIComponent(createdRequirement.id)}&path=prototype%2Fx.html&ticket=forged`)
  check('伪造票据读不了预览', forgedPreview.status === 401, `HTTP ${forgedPreview.status}`)
  const crossPreview = await jsonFetch(`/dsh-workbench/api/design-preview?requirementId=req-other&path=prototype%2Fx.html&ticket=${encodeURIComponent(String(ticket))}`)
  check('票据不能读别的需求', crossPreview.status === 403, `HTTP ${crossPreview.status}`)

  console.log('== 空白画布 ==')
  const blankAnonymous = await jsonFetch('/dsh-workbench/api/design/blank-canvas', {
    method: 'POST', body: { requirementId: createdRequirement.id },
  })
  check('未登录不能创建空白画布', blankAnonymous.status === 401, `HTTP ${blankAnonymous.status}`)
  const blankBad = await jsonFetch('/dsh-workbench/api/design/blank-canvas', {
    method: 'POST', cookie: lisiCookie, body: {}, headers: { origin: bff.base },
  })
  check('缺少需求 ID 时拒绝创建空白画布', blankBad.status === 400, `HTTP ${blankBad.status}`)
  const blank = await jsonFetch('/dsh-workbench/api/design/blank-canvas', {
    method: 'POST', cookie: lisiCookie, body: { requirementId: createdRequirement.id }, headers: { origin: bff.base },
  })
  check(
    '登录后按需求创建空白画布',
    blank.status === 200 && path.basename(String(blank.data?.path ?? '')) === '_canvas.html' && fs.existsSync(String(blank.data?.path ?? '')),
    blank.text,
  )
  const blueprint = await jsonFetch('/dsh-workbench/api/design/blank-canvas', {
    method: 'POST', cookie: lisiCookie, body: { requirementId: createdRequirement.id, kind: 'design' }, headers: { origin: bff.base },
  })
  const blueprintPath = String(blueprint.data?.path ?? '')
  check(
    '设计会话也能创建空白画布，落在 design/',
    blueprint.status === 200 && path.basename(blueprintPath) === '_canvas.html' && path.basename(path.dirname(blueprintPath)) === 'design',
    blueprint.text,
  )
  const blankState = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  const blankRequirement = (blankState.data?.requirements ?? []).find(item => item.id === createdRequirement.id)
  check('空白画布不计入原型页面', (blankRequirement?.prototypeFiles ?? []).length === 0, JSON.stringify(blankRequirement?.prototypeFiles))
  check('空白画布不计入设计稿', (blankRequirement?.designFiles ?? []).length === 0, JSON.stringify(blankRequirement?.designFiles))

  console.log('== 本地文件夹边界 ==')
  const otherUserDir = wangwuState.data.baseDir
  const outside = await jsonFetch('/dsh-workbench/api/folders/ensure', {
    method: 'POST', cookie: lisiCookie, body: { parent: otherUserDir, name: 'escape' }, headers: { origin: bff.base },
  })
  check('禁止在其他用户顶级目录建需求目录', outside.status === 403, `HTTP ${outside.status}`)
  const iterationDir = path.join(WORKBENCH_BASE, 'lisi', 'ITER-TEST')
  fs.mkdirSync(iterationDir, { recursive: true })
  const traversal = await jsonFetch('/dsh-workbench/api/folders/ensure', {
    method: 'POST', cookie: lisiCookie, body: { parent: iterationDir, name: '../escape' }, headers: { origin: bff.base },
  })
  const realBase = fs.realpathSync(WORKBENCH_BASE)
  const traversalPath = String(traversal.data?.path ?? '')
  check(
    '目录名穿越被消解在工作台内',
    traversal.status === 200 && (traversalPath.startsWith(WORKBENCH_BASE) || traversalPath.startsWith(realBase)),
    traversal.text,
  )
  const topLevel = await jsonFetch('/dsh-workbench/api/folders/ensure', {
    method: 'POST', cookie: lisiCookie, body: { parent: lisiState.data.baseDir, name: 'ITER-TOP' }, headers: { origin: bff.base },
  })
  check(
    '允许在顶级文件夹下建迭代目录',
    topLevel.status === 200 && path.basename(String(topLevel.data?.path ?? '')) === 'ITER-TOP',
    topLevel.text,
  )
  const sameName1 = await jsonFetch('/dsh-workbench/api/folders/ensure', {
    method: 'POST', cookie: lisiCookie, body: { parent: iterationDir, name: '同名需求', unique: true }, headers: { origin: bff.base },
  })
  const sameName2 = await jsonFetch('/dsh-workbench/api/folders/ensure', {
    method: 'POST', cookie: lisiCookie, body: { parent: iterationDir, name: '同名需求', unique: true }, headers: { origin: bff.base },
  })
  check(
    '同名需求目录自动加序号',
    sameName1.status === 200 && sameName2.status === 200
      && path.basename(String(sameName1.data?.path ?? '')) === '同名需求'
      && path.basename(String(sameName2.data?.path ?? '')) === '同名需求 (2)',
    `${sameName1.text} ${sameName2.text}`,
  )
  const rootFolder = await jsonFetch('/dsh-workbench/api/onboarding/complete', {
    method: 'POST', cookie: lisiCookie, body: { topLevelFolder: path.parse(process.cwd()).root, platformIds: [], activeRole: null }, headers: { origin: bff.base },
  })
  check('禁止把文件系统根目录设为顶级文件夹', rootFolder.status === 403, `HTTP ${rootFolder.status}`)

  console.log('== 删除需求时的本机清理 ==')
  const doomed = await jsonFetch('/dsh-workbench/api/requirements', {
    method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders, body: { title: '待删除需求' },
  })
  check('可创建待删除需求', doomed.status === 201, doomed.text)
  const doomedId = doomed.data?.requirement?.id ?? ''
  const doomedState = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  const doomedFolder = String((doomedState.data?.requirements ?? []).find(item => item.id === doomedId)?.folderPath ?? '')
  fs.mkdirSync(path.join(doomedFolder, 'prototype'), { recursive: true })
  fs.writeFileSync(path.join(doomedFolder, 'prototype', 'index.html'), '<html></html>')
  check('待删除需求已有本机原型', doomedFolder !== '' && fs.existsSync(path.join(doomedFolder, 'prototype', 'index.html')), doomedFolder)
  const sibling = path.join(path.dirname(doomedFolder), '别人的需求')
  fs.mkdirSync(sibling, { recursive: true })
  fs.writeFileSync(path.join(sibling, 'keep.txt'), 'keep')
  const doomedDelete = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(doomedId)}`, {
    method: 'DELETE', cookie: lisiCookie, headers: { origin: bff.base },
  })
  check('删除需求成功', doomedDelete.status === 200, doomedDelete.text)
  check('需求目录随需求一起删除', !fs.existsSync(doomedFolder), doomedFolder)
  check(
    '删除结果带清理明细',
    Array.isArray(doomedDelete.data?.deletedFolders) && doomedDelete.data.deletedFolders.includes(path.basename(doomedFolder)),
    JSON.stringify(doomedDelete.data?.deletedFolders),
  )
  check('删除不影响同级的其他目录', fs.existsSync(path.join(sibling, 'keep.txt')), sibling)

  // 用户手工改过目录名时不能替人做主：目录留着，删除结果里也不报失败。
  const renamed = await jsonFetch('/dsh-workbench/api/requirements', {
    method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders, body: { title: '改过名的需求' },
  })
  const renamedId = renamed.data?.requirement?.id ?? ''
  const renamedState = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  const renamedFolder = String((renamedState.data?.requirements ?? []).find(item => item.id === renamedId)?.folderPath ?? '')
  const customFolder = path.join(path.dirname(renamedFolder), '我自己起的名字')
  fs.mkdirSync(renamedFolder, { recursive: true })
  fs.renameSync(renamedFolder, customFolder)
  fs.writeFileSync(path.join(customFolder, 'keep.txt'), 'keep')
  const renamedDelete = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(renamedId)}`, {
    method: 'DELETE', cookie: lisiCookie, headers: { origin: bff.base },
  })
  check('改名后的目录不随需求删除', renamedDelete.status === 200 && fs.existsSync(path.join(customFolder, 'keep.txt')), customFolder)

  console.log('== 开发工作区：本机 Git 校验、权限与响应脱敏 ==')
  const workspaceRequirement = await jsonFetch('/dsh-workbench/api/requirements', {
    method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders, body: { title: '开发工作区 BFF 测试' },
  })
  const workspaceId = workspaceRequirement.data?.requirement?.id ?? ''
  const workspaceState = await jsonFetch('/dsh-workbench/api/state', { cookie: lisiCookie })
  const workspaceRequirementData = (workspaceState.data?.requirements ?? []).find(item => item.id === workspaceId)
  const workspaceDir = String(workspaceRequirementData?.folderPath ?? '')
  check('开发工作区测试需求已创建', workspaceId !== '' && workspaceDir !== '', workspaceRequirement.text)
  if (workspaceId !== '' && workspaceDir !== '') {
    const workspaceSessionRoot = path.join(WORKBENCH_BASE, 'lisi', 'ITER-WORKSPACE')
    fs.mkdirSync(workspaceSessionRoot, { recursive: true })
    const workspaceSession = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(workspaceId)}/sessions`, {
      method: 'POST',
      cookie: lisiCookie,
      headers: browserLoginHeaders,
      body: {
        type: 'requirement',
        label: '工作区测试会话',
        dshSessionId: 'bff-workspace-session',
        workspaceId: 'bff-workspace',
        folderPath: workspaceSessionRoot,
      },
    })
    check('工作区测试需求已关联会话', workspaceSession.status === 200, workspaceSession.text.slice(0, 160))
    const workspaceBind = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(workspaceId)}/bind`, {
      method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders,
      body: { sessionRecordId: workspaceSession.data?.requirement?.sessions?.find(item => item.label === '工作区测试会话')?.id },
    })
    check('工作区测试需求已完成会话绑定', workspaceBind.status === 200, workspaceBind.text.slice(0, 160))
    const submitWorkspace = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(workspaceId)}/submit`, {
      method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders, body: { summary: '工作区测试发布' },
    })
    check('工作区测试需求已发布', submitWorkspace.status === 200 && submitWorkspace.data?.requirement?.status === 'published', submitWorkspace.text.slice(0, 160))
    // 内置产品账号没有平台开发权限；用管理员验证 BFF 本机检查和响应契约。
    const adminLogin = await jsonFetch('/dsh-workbench/api/auth/mock', { method: 'POST', headers: browserLoginHeaders, body: { userId: 'admin' } })
    const adminCookie = adminLogin.cookie
    const claimWorkspace = await jsonFetch(`/dsh-workbench/api/requirements/${encodeURIComponent(workspaceId)}/dev-claim`, {
      method: 'POST', cookie: adminCookie, headers: browserLoginHeaders, body: { platformId: 'trade-server', estimateDays: 2 },
    })
    check('管理员可认领工作区测试平台', claimWorkspace.status === 200, claimWorkspace.text.slice(0, 160))
    const adminState = await jsonFetch('/dsh-workbench/api/state', { cookie: adminCookie })
    const adminRequirement = (adminState.data?.requirements ?? []).find(item => item.id === workspaceId)
    const adminDir = String(adminRequirement?.folderPath ?? '')
    check('管理员可查看已发布的工作区测试需求', adminDir !== '', workspaceId)
    if (adminDir !== '') {
      const git = (...args) => execFileSync('git', args, { cwd: adminDir, stdio: 'pipe' })
      const repoRelative = 'repos/trade-server'
      const repo = path.join(adminDir, ...repoRelative.split('/'))
      fs.mkdirSync(repo, { recursive: true })
      check('测试仓库初始化成功', (() => {
        try { git('init', repoRelative); return true } catch { return false }
      })())
      fs.writeFileSync(path.join(repo, 'README.md'), 'workspace test\n')
      fs.writeFileSync(path.join(repo, '.gitignore'), 'ignored.txt\n')
      const badRepoCases = [
        ['拒绝绝对工作区路径', os.tmpdir()],
        ['拒绝工作区路径穿越', '../outside'],
        ['拒绝隐藏工作区目录', '.git'],
        ['拒绝密钥工作区目录', '.env'],
        ['拒绝过深工作区路径', 'a/b/c/d/e'],
        ['拒绝控制字符工作区路径', 'repos/trade\nserver'],
      ]
      for (const [label, value] of badRepoCases) {
        const rejected = await jsonFetch('/dsh-workbench/api/dev-workspace', {
          method: 'POST', cookie: adminCookie, headers: browserLoginHeaders,
          body: { requirementId: workspaceId, platformId: 'trade-server', workspacePath: value },
        })
        check(label, rejected.status === 400, `HTTP ${rejected.status} ${rejected.text.slice(0, 120)}`)
      }
      const missingRepo = await jsonFetch('/dsh-workbench/api/dev-workspace', {
        method: 'POST', cookie: adminCookie, headers: browserLoginHeaders,
        body: { requirementId: workspaceId, platformId: 'trade-server', workspacePath: 'repos/missing' },
      })
      check('不存在的本机仓库被拒绝', missingRepo.status === 404, `HTTP ${missingRepo.status} ${missingRepo.text.slice(0, 120)}`)
      fs.mkdirSync(path.join(repo, 'src'), { recursive: true })
      const nestedRepo = await jsonFetch('/dsh-workbench/api/dev-workspace', {
        method: 'POST', cookie: adminCookie, headers: browserLoginHeaders,
        body: { requirementId: workspaceId, platformId: 'trade-server', workspacePath: `${repoRelative}/src` },
      })
      check('只接受 Git 仓库根目录', nestedRepo.status === 400, `HTTP ${nestedRepo.status} ${nestedRepo.text.slice(0, 120)}`)
      const setup = await jsonFetch('/dsh-workbench/api/dev-workspace', {
        method: 'POST', cookie: adminCookie, headers: browserLoginHeaders,
        body: { requirementId: workspaceId, platformId: 'trade-server', workspacePath: repoRelative },
      })
      const workspaceTask = setup.data?.requirement?.devTasks?.find(item => item.platformId === 'trade-server')
      check('合法工作区绑定成功', setup.status === 200 && workspaceTask?.workspacePath === repoRelative, setup.text.slice(0, 200))
      check('工作区初始化时间落库', typeof workspaceTask?.workspaceInitializedAt === 'string' && workspaceTask.workspaceInitializedAt !== '')
      check('绑定工作区不写本机绝对路径', !setup.text.includes(adminDir), setup.text.slice(0, 200))

      const workspaceGet = await jsonFetch(
        `/dsh-workbench/api/dev-workspace?requirementId=${encodeURIComponent(workspaceId)}&platformId=trade-server`,
        { cookie: adminCookie, headers: { 'x-workbench-test-remote': '1' } },
      )
      const workspace = workspaceGet.data?.workspace
      const expectedChanges = [
        { status: '??', path: '.gitignore' },
        { status: '??', path: 'README.md' },
      ]
      check(
        'GET 返回分支、未提交文件、计数与初始化时间',
        workspaceGet.status === 200
          && workspace?.workspacePath === repoRelative
          && typeof workspace?.branch === 'string'
          && workspace.changedFiles === expectedChanges.length
          && JSON.stringify(workspace?.changes) === JSON.stringify(expectedChanges)
          && workspace?.workspaceInitializedAt === workspaceTask?.workspaceInitializedAt,
        workspaceGet.text.slice(0, 300),
      )
      check('GET 工作区不泄漏 localPath 或需求目录', workspace?.localPath === undefined && !workspaceGet.text.includes(adminDir), workspaceGet.text.slice(0, 200))
      const missingQuery = await jsonFetch('/dsh-workbench/api/dev-workspace?requirementId=req-x', { cookie: adminCookie })
      check('GET 缺少平台 ID 返回 400', missingQuery.status === 400, `HTTP ${missingQuery.status}`)

      // BFF 的查看权限与后端写入权限是两层门禁；QA 即便通过后端权限也不能读管理员本机目录。
      const qaWorkspaceGet = await jsonFetch(
        `/dsh-workbench/api/dev-workspace?requirementId=${encodeURIComponent(workspaceId)}&platformId=trade-server`,
        { cookie: lisiCookie },
      )
      check('其他普通角色不能查看开发工作区', qaWorkspaceGet.status === 403, `HTTP ${qaWorkspaceGet.status} ${qaWorkspaceGet.text.slice(0, 120)}`)
      const qaWorkspacePost = await jsonFetch('/dsh-workbench/api/dev-workspace', {
        method: 'POST', cookie: lisiCookie, headers: browserLoginHeaders,
        body: { requirementId: workspaceId, platformId: 'trade-server', workspacePath: repoRelative },
      })
      check('其他普通角色不能写入开发工作区', qaWorkspacePost.status === 403, `HTTP ${qaWorkspacePost.status} ${qaWorkspacePost.text.slice(0, 120)}`)
      const missingWorkspaceGet = await jsonFetch(
        `/dsh-workbench/api/dev-workspace?requirementId=${encodeURIComponent(workspaceId)}&platformId=user-server`,
        { cookie: adminCookie },
      )
      check('不存在的开发任务返回 404', missingWorkspaceGet.status === 404, `HTTP ${missingWorkspaceGet.status}`)
    }
  }

  console.log()
  if (fail !== 0) {
    console.error(`失败 ${fail} 项，通过 ${pass} 项`)
    process.exitCode = 1
  } else {
    console.log(`全部通过（${pass} 项）`)
  }
} finally {
  if (bff !== null) await new Promise((resolve) => bff.server.close(resolve))
  await stopServer()
  if (logFd !== null) {
    try { fs.closeSync(logFd) } catch {}
    logFd = null
  }
  fs.rmSync(TMP, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
}
