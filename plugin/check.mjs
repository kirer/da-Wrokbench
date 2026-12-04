import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))
const libDir = path.join(here, 'lib')
const libFiles = fs.readdirSync(libDir).filter(name => name.endsWith('.js')).sort().map(name => path.join('lib', name))
const targets = ['index.js', ...libFiles, 'client.js', 'client.canvas.js', 'build.mjs', 'check.mjs']

for (const rel of targets) {
  const full = path.join(here, rel)
  const res = spawnSync(process.execPath, ['--check', full], { encoding: 'utf8' })
  if (res.status !== 0) {
    console.error(`[check] 语法检查失败: ${rel}\n${res.stderr || res.stdout}`)
    process.exit(res.status || 1)
  }
}

const clientPath = path.join(here, 'client.js')
const clientBefore = fs.readFileSync(clientPath, 'utf8')
if (clientBefore.includes('\r')) {
  console.error('[check] plugin/client.js 包含裸 \\r')
  process.exit(1)
}
if (/\/\*__[A-Z0-9_]+__\*\//.test(clientBefore)) {
  console.error('[check] plugin/client.js 包含未替换的占位符')
  process.exit(1)
}

// 校验 client.js 与 src/ 构建零漂移（写入临时比较：build.mjs 确定性输出）
const buildRes = spawnSync(process.execPath, [path.join(here, 'build.mjs')], { encoding: 'utf8' })
if (buildRes.status !== 0) {
  console.error(`[check] build.mjs 执行失败:\n${buildRes.stderr || buildRes.stdout}`)
  process.exit(buildRes.status || 1)
}
const clientAfter = fs.readFileSync(clientPath, 'utf8')
if (clientBefore !== clientAfter) {
  fs.writeFileSync(clientPath, clientBefore)
  console.error('[check] plugin/client.js 与 plugin/src/ 不同步，请运行 node plugin/build.mjs')
  process.exit(1)
}

const enumsSrc = fs.readFileSync(path.join(here, 'lib', 'enums.js'), 'utf8')
for (const name of ['REQUIREMENT_STATUSES', 'DESIGN_STATUSES', 'DEV_TASK_STATUSES']) {
  if (!new RegExp(`export const ${name} = /\\*\\* @type \\{const\\} \\*/`).test(enumsSrc)) {
    console.error(`[check] enums.js 缺少 @type {const}: ${name}`)
    process.exit(1)
  }
}

const typesSrc = fs.readFileSync(path.join(here, 'types.d.ts'), 'utf8')
if (typesSrc.includes('dependsOn')) {
  console.error('[check] types.d.ts 存在已废弃幽灵字段 dependsOn')
  process.exit(1)
}
for (const iface of ['User', 'Project', 'PlatformGroup', 'Platform', 'Iteration', 'DevTask', 'TestRun', 'Requirement', 'Skill', 'Notification', 'Event', 'WorkbenchState']) {
  if (!typesSrc.includes(`export interface ${iface}`)) {
    console.error(`[check] types.d.ts 缺少接口: ${iface}`)
    process.exit(1)
  }
}

console.log(`[check] OK (${targets.length} JS files syntax-checked, client.js in sync, contracts valid)`)
