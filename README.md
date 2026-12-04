# DSH 部门研发工作台

DSH 插件形态的部门研发工作台：左侧是迭代 / 需求 / 通知 / 技能入口；需求本身是一整页工作面
（参与者卡片 + 原型/设计画布 + 右侧会话坞）。产品发布需求后由设计、各端开发、测试各自认领并
报工期，自动排期、设计交付、开发与提测、封板发布都在会话里完成，共享数据由 Rust 团队服务端保存。

**插件代码在 `plugin/`**：`package.json`、`index.js`、`client.js` 和 `vendor/canvas/` 都在这个目录里，
`dsh plugin add <仓库路径>/plugin` 指向它；服务端、脚本和文档在仓库根目录的其他文件夹。

## 快速开始

### 1. 启动服务端

开发时直接 `cargo run`（默认 `127.0.0.1:3210`，数据库 `server/data/workbench.db`）：

```bash
cd server
cargo run
```

用构建产物在后台跑：

```bash
(cd server && cargo build)
mkdir -p runtime/server
DATABASE_PATH="$PWD/runtime/server/workbench.db" \
  nohup server/target/debug/dsh-workbench-server >> runtime/server/server.log 2>&1 &
curl -s http://127.0.0.1:3210/health
```

Docker + Postgres：复制 `.env.example` 为 `.env`，用 `openssl rand -hex 32` 生成并填入
`POSTGRES_PASSWORD` / `WORKBENCH_AUTH_SECRET` / `WORKBENCH_INTERNAL_TOKEN`，然后：

```bash
docker compose up -d --build
```

环境变量见 [`.env.example`](.env.example)；完整的测试准备与验收步骤见
[`TESTING.md`](TESTING.md)。

### 容器测试（Kiri / Docker）

完整的部署、认证、测试和排障步骤见 [Kiri 容器测试指南](docs/Kiri容器测试指南.md)。
Kiri 支持 `docker compose`，可直接在本仓库启动完整测试环境：

```bash
# 已有 .env 时不要覆盖，只补缺少的配置项
cp -n .env.example .env
# 在 .env 填入 POSTGRES_PASSWORD、WORKBENCH_AUTH_SECRET、WORKBENCH_INTERNAL_TOKEN
docker compose up -d --build
```

- Rust 团队服务端：`http://127.0.0.1:3310/health`（Postgres 数据在 `workbench-pg` 卷）。
- DSH 网页端：`http://127.0.0.1:8090`（版本默认 `0.2.2-rc.5`，可用 `.env` 的 `DSH_VERSION` 覆盖）。
- 网页端的 profile、插件、会话和用户需求目录全部保存在容器内 `dsh-web-data:/data` 卷；
  不挂载宿主机的 `~/.dsh`、仓库目录或用户目录。需要换插件时修改代码并重新构建：
  `docker compose build dsh-web && docker compose up -d dsh-web`，已有会话保留。
- 开启多人测试后，各内置用户的默认顶级目录为 `/data/workbench/<用户 id>`（例如
  `/data/workbench/lisi`、`/data/workbench/wangwu`），用户在设置里显式配置的目录仍优先。
- **首次打开或重启容器后**，先查看带启动 token 的访问地址：`docker compose logs dsh-web`，
  找到 `dsh web:` 行并用浏览器打开完整地址。该地址含凭据，只应发给预期测试人员。
  浏览器通过它交换认证 Cookie 后，才可直接访问 `http://127.0.0.1:8090`；直接访问根路径
  出现 `dsh web authentication required` 表示尚未认证，并非服务故障。两个回环地址均在信任列表中。
- `/tmp` 使用 `exec` 临时挂载：DSH 会把原生插件复制到临时目录后加载，Kiri 默认的
  `noexec` 会导致网页端启动失败。
- 冒烟验证：先启动容器，再按健康检查、token URL、插件健康、8 用户目录与卷边界逐项检查；
  操作命令见 [Kiri 容器测试指南](docs/Kiri容器测试指南.md#42-冒烟验证)。
- Rust 单元测试也在容器内运行：
  `docker build --target test --build-arg DOCKER_REGISTRY_PREFIX=docker.m.daocloud.io/library/ -t dsh-workbench-server:test server`，
  然后 `docker run --rm dsh-workbench-server:test`。
- 全部停止：`docker compose down`；不要加 `-v`，除非明确要清空测试数据。
- 如果本机无法直连 Docker Hub，可在 `.env` 设置 `DOCKER_REGISTRY_PREFIX=docker.m.daocloud.io/library/`；
  后端构建镜像、Node 与 Postgres 基础镜像都会使用该前缀。默认留空。
- 构建默认使用阿里云 Debian 源和 rsproxy Rust 源；可用 `APT_MIRROR`、`CARGO_REGISTRY_MIRROR` 覆盖。

### 开发阶段工作台

开发认领后可在需求卡片中绑定本地 Git 仓库、查看未提交变更、记录实现说明、自测结果和阻塞，并在完成后提测给测试角色。代码仍由 DSH 会话修改，分支、MR 和流水线由 GitLab 管理，工作台不做在线 IDE。

完整的功能范围、角色权限、需求状态和业务规则见 [产品功能业务说明](docs/产品功能业务说明.md)。

### 2. 安装并启动插件（桌面 / 非容器）

```bash
REPO_ROOT="$(git rev-parse --show-toplevel)"
# 首次：以默认 web profile 为底建 workbench-poc（已有则跳过，否则会被覆盖）
[ -d ~/.dsh/profiles/workbench-poc ] || \
  dsh --profile workbench-poc --from-default-profile web --dump-config >/dev/null
dsh plugin --profile workbench-poc add "$REPO_ROOT/plugin"

WORKBENCH_SERVER_URL=http://127.0.0.1:3210 \
DSH_WORKBENCH_BASE="$REPO_ROOT/runtime/workbench" \
dsh --profile workbench-poc --no-open --port 3199
```

打开终端输出的带 token URL，左侧出现「研发工作台」。

DeepSeek Harness 桌面端加载的是 `~/.dsh/profiles/desktop`：把上面的 `--profile workbench-poc`
换成 `--profile desktop`；本地改代码后用 `(cd plugin && npm pack --pack-destination ../dist)` 出包，
在该 profile 里重装 tgz 并重启客户端。

### 3. 登录与测试员工

Mock 模式在登录页直接点员工进入，然后完成首次引导（默认身份、负责平台、本机顶级文件夹）。
种子员工固定 8 人（容器测试时顶级目录为 `/data/workbench/<用户 id>`）：

| 员工 | 角色 | 负责平台 |
| --- | --- | --- |
| 张三 | 负责人 | — |
| 李四 | 产品 | — |
| 王五 | 设计 | — |
| 赵六 | 开发 | 交易服务端、用户服务端 |
| 孙八 | 开发 | Web、小程序 |
| 周九 | 开发 | iOS、Android、鸿蒙 |
| 钱七 | 测试 | — |
| 管理员 | 管理员 | — |

- **改员工**（姓名 / 角色 / 平台 / 启用停用）：管理员 → 设置 → 用户与角色。
- **加员工**：接钉钉后由「设置 → 钉钉同步」按通讯录创建和停用；本机 mock 模式没有新增入口，
  需要新的测试账号就在 `server/src/seed.rs` 里加，再用新的临时数据库启动验证。

## 测试数据

- **云栖民宿手工验收**（1 项目 · 3 迭代 · 7 需求，含启动 / 打包 / 安装插件和每个角色可直接发的提示词）：
  [`TESTING.md`](TESTING.md)
- **DSH 会话备份 / 恢复（Windows）**：双击 `tools\dsh-session-manager.cmd` 打开菜单，
  或直接运行 `tools\dsh-session-backup.ps1 backup|list|restore`。`tools\dsh-session-restore.cmd`
  是恢复快捷入口。恢复前会自动备份当前状态，失败时回滚；只操作 DSH 会话状态，不删除项目目录。
- **DSH 会话备份 / 恢复（macOS / Linux）**：运行 `bash tools/dsh-session-backup.sh backup|list|restore`；
  备份默认放在 `~/.dsh-session-backups`，可用 `DSH_HOME`、`BACKUP_DIR`、`KEEP` 覆盖。
- **测试数据**：本仓库不再提供一键清空脚本。需要干净基线时，为服务端指定新的临时
  `DATABASE_PATH`，使用独立的 DSH profile 和顶级目录，避免影响现有会话。

## 目录

```text
.
├── plugin/                   DSH 插件包（dsh plugin add 指向这里）
│   ├── index.js             插件入口：装配路由、工具、技能、命令与设计画布
│   ├── lib/                 宿主 BFF 实现（按职责拆分）
│   │   ├── config.js        环境与常量：服务端地址、内部令牌、鉴权 Cookie
│   │   ├── util.js          httpError / escapeHtml 等通用工具
│   │   ├── greeting.js      会话开场白与引导消息
│   │   ├── local.js         本机状态与需求目录：local.json、路径校验、文件扫描
│   │   ├── server.js        团队服务端客户端与 /state 缓存
│   │   ├── http.js          同源 Cookie、CSRF、会话、预览票据等 HTTP 基础
│   │   ├── state.js         服务端记录与本机目录 / DSH 会话的合并
│   │   ├── routes.js        /dsh-workbench/api/* 路由
│   │   ├── format.js        状态、角色、平台等展示文案
│   │   ├── ops.js           需求目录、原型 / 设计 / 测试报告同步与上传
│   │   ├── tools.js         会话工具注册
│   │   ├── skills.js        技能与角色目录
│   │   ├── commands.js      斜杠命令
│   │   └── canvas.js        设计画布挂载
│   ├── client.js            浏览器主面板：工作台、迭代、需求页、通知、设置
│   ├── client.canvas.js     设计画布 client chunk
│   ├── cordis.patch.yml     DSH 插件挂载补丁
│   ├── package.json         插件清单与脚本（check / pack / test:bff）
│   └── vendor/
│       └── canvas/          设计画布宿主端（源自 MIT 授权的 dsh-design-studio，见 LICENSE）
│           ├── index.js     画布服务装配
│           ├── serve.js     预览服务与文件路由
│           ├── browser.js   画布浏览器端桥接
│           ├── core.js      画布核心：节点、编辑、历史
│           ├── handoff.js   设计稿交付与打包
│           ├── htmlpack.js  单文件 HTML 打包
│           ├── gallery/     页面模板与素材（css / html / pack / policy / routes / zip）
│           ├── skills/ui-design/  ui-design 技能
│           └── 其余模块      annotations / bundle / canvthumb / doc / draft / draft-page /
│                             edits / frames / history / impl / kinds / look / photo-assets /
│                             picker / skill / slot / styles / system / tweaks / works
├── server/                  Rust 团队服务端（axum）
│   ├── src/
│   │   ├── main.rs          启动、配置与路由
│   │   ├── api.rs           HTTP 接口与鉴权
│   │   ├── domain.rs        业务规则：发布与认领、排期、设计、开发、测试、发布
│   │   ├── models.rs        数据模型
│   │   ├── schedule.rs      自动排期（同人串行、不同人并行）
│   │   ├── db.rs            SQLite 持久化
│   │   ├── pg.rs            Postgres 持久化
│   │   ├── seed.rs          种子数据（8 名测试员工与演示项目）
│   │   ├── dingtalk.rs      钉钉登录与通讯录同步
│   │   ├── gitlab.rs        GitLab 分支 / MR / 流水线 / Webhook
│   │   └── experience.rs    需求活文档与经验沉淀
│   ├── tests/
│   │   ├── mock-integrations.mjs  钉钉 / GitLab mock
│   │   ├── test-api.sh            API 回归
│   │   ├── test-integrations.sh   集成回归（脚本自起临时服务端）
│   │   └── test-gitlab-real.sh    真实 GitLab 回归
│   └── Dockerfile           Debian 运行镜像（docker-compose 使用）
├── tests/
│   ├── bff-unit.mjs         BFF / 工具 / 静态约束单元回归
│   └── host-bff.mjs         宿主 BFF 回归（Cookie / CSRF / 会话归属 / 路径边界）
├── tools/                   DSH 会话备份 / 恢复
│   ├── dsh-session-manager.cmd       Windows 备份 / 恢复菜单
│   ├── dsh-session-restore.cmd       Windows 恢复快捷入口
│   ├── dsh-session-manager.ps1       Windows 备份 / 恢复流程
│   ├── dsh-session-backup.ps1        Windows 备份、列表与安全恢复
│   └── dsh-session-backup.sh         macOS / Linux 备份、列表与安全恢复
├── docs/                    功能业务说明、容器测试与手工验收指南
├── TESTING.md               从装服务端到逐角色验收的完整指南
├── docker/                  DSH 网页端容器镜像与启动脚本
├── docker-compose.yml       Postgres + 服务端 + DSH 网页端编排
├── .github/workflows/ci.yml CI：格式检查、构建、单元 / API / 集成回归
└── .env.example             Docker / 生产环境变量样例
```

运行时生成（不提交）：`runtime/`（DSH 工作目录与临时库）、`server/data/`（SQLite）、
`dist/`（打包产物）、`.local/`、`.env`；桌面端本机映射在 `~/.dsh/cache/dsh-workbench-poc/local.json`。

## 验证

```bash
(cd server && cargo test && cargo build)                      # 服务端单元测试
(cd server && DATABASE_PATH=/tmp/wb.db PORT=3211 ./target/debug/dsh-workbench-server &) ; sleep 2
BASE=http://127.0.0.1:3211 bash server/tests/test-api.sh      # API 回归（临时库）
bash server/tests/test-integrations.sh                        # 钉钉 / GitLab 集成回归
node tests/host-bff.mjs                                       # 宿主 BFF 回归
(cd plugin && npm run check && npm run pack:dry)               # 插件语法与打包
```

## 本机数据

| 路径 | 内容 | 是否提交 |
| --- | --- | --- |
| `runtime/` | DSH 工作目录、需求文件夹、临时数据库 | 否 |
| `server/data/` | SQLite 数据库 | 否 |
| `server/target/` | Rust 构建产物 | 否 |
| `dist/` | `npm pack` 产物 | 否 |
| `~/.dsh/cache/dsh-workbench-poc/local.json` | 本机路径与 DSH 会话映射，**不要上传** | 仓库外 |
| `~/.dsh-session-backups/` | DSH 会话备份，包含本机路径，**不要上传** | 仓库外 |

## 生产

必须设置 `APP_ENV=production` 和强随机 `WORKBENCH_AUTH_SECRET` / `WORKBENCH_INTERNAL_TOKEN`，
在反向代理上启用 HTTPS，并接入钉钉登录；配置项见 [`.env.example`](.env.example)。
