# Kiri 容器测试指南

本文说明如何用 Kiri（Docker / Compose 兼容）部署完整的研发工作台测试环境，包括 Rust 团队服务端、Postgres、DSH 网页端和工作台插件。日常测试均在容器中进行，不依赖宿主机上的 Rust 构建工具、Node 运行环境或桌面 DSH profile。

> 适用版本：DSH `0.2.2-rc.5`。本文命令在 Windows + Git Bash 环境实测；PowerShell 可直接执行其中大部分 Docker 命令，涉及 Bash 脚本和循环的命令请使用 Git Bash。

## 1. 测试架构

```text
浏览器
  │  http://127.0.0.1:8090/?token=...
  ▼
dsh-workbench-web（DSH Web + 工作台插件）
  │  WORKBENCH_SERVER_URL=http://workbench-server:3210
  ▼
dsh-workbench-server（Rust / axum）
  │  DATABASE_URL=postgres://...@postgres:5432/workbench
  ▼
dsh-workbench-postgres（Postgres 16）
```

| 服务 | 宿主机地址 | 容器内端口 | 数据位置 |
| --- | --- | --- | --- |
| DSH 网页端 | `http://127.0.0.1:8090` | `8080` | `dsh-web-data:/data` |
| Rust 团队服务端 | `http://127.0.0.1:3310` | `3210` | Postgres 数据在 `workbench-pg:/var/lib/postgresql/data` |
| Postgres | 不对外发布 | `5432` | `workbench-pg` 命名卷 |

两个 HTTP 端口都只绑定宿主机回环地址 `127.0.0.1`，局域网设备不能直接访问。

### 1.1 数据边界

DSH 网页端的以下数据全部保存在 `dsh-web-data:/data` 命名卷中：

- DSH profile、插件安装状态和用户配置；
- DSH 会话、缓存和运行时文件；
- 各内置用户的需求目录 `/data/workbench/<userId>`。

容器**不挂载**宿主机的 `~/.dsh`、仓库目录、用户目录或需求目录。因此：

- 不会读取或污染桌面 DSH 的会话和配置；
- 删除容器后，只要保留命名卷，数据仍然存在；
- 只有明确执行 `docker compose down -v` 才会删除卷，日常停止不要加 `-v`。

### 1.2 用户目录隔离

容器默认开启 `DSH_WORKBENCH_PER_USER_DIRS=1`。8 个内置用户首次登录时使用各自的顶级目录：

| 用户 | ID | 默认顶级目录 |
| --- | --- | --- |
| 张三 | `zhangsan` | `/data/workbench/zhangsan` |
| 李四 | `lisi` | `/data/workbench/lisi` |
| 王五 | `wangwu` | `/data/workbench/wangwu` |
| 赵六 | `zhaoliu` | `/data/workbench/zhaoliu` |
| 孙八 | `sunba` | `/data/workbench/sunba` |
| 钱七 | `qianqi` | `/data/workbench/qianqi` |
| 周九 | `zhoujiu` | `/data/workbench/zhoujiu` |
| 管理员 | `admin` | `/data/workbench/admin` |

用户在设置中显式配置的 `topLevelFolder` 仍然优先；只有在没有配置时，才使用上述按用户 ID 划分的默认目录。

## 2. 首次准备

以下命令均在仓库根目录执行：

```bash
cd /e/da-Wrokbench
```

### 2.1 创建本地环境变量

```bash
cp .env.example .env
```

编辑 `.env`，至少填写以下三项随机密钥：

```dotenv
POSTGRES_PASSWORD=<随机值>
WORKBENCH_AUTH_SECRET=<至少 32 字符随机值>
WORKBENCH_INTERNAL_TOKEN=<随机值>
```

可使用 Git Bash 或 WSL 生成随机值：

```bash
openssl rand -hex 32
```

容器测试保持以下配置：

```dotenv
APP_ENV=development
WORKBENCH_AUTH_PROVIDER=mock
WORKBENCH_PORT=3310
DSH_WEB_PORT=8090
DSH_VERSION=0.2.2-rc.5
```

`.env` 已在 `.gitignore` 中忽略，不要提交，也不要把密钥或 token 写进文档、截图和 issue。

### 2.2 镜像源配置（按需）

如果本机可以正常访问 Docker Hub，`DOCKER_REGISTRY_PREFIX` 留空。国内网络无法直连时，可设置：

```dotenv
DOCKER_REGISTRY_PREFIX=docker.m.daocloud.io/library/
APT_MIRROR=mirrors.aliyun.com
CARGO_REGISTRY_MIRROR=rsproxy.cn
```

该前缀用于 Node、Rust、Debian 和 Postgres 基础镜像；Debian 软件包走 `APT_MIRROR`，Cargo 依赖走 `CARGO_REGISTRY_MIRROR`。修改这些构建参数后需要重新构建镜像。

## 3. 启动、停止与检查

### 3.1 构建并启动

```bash
docker compose up -d --build
```

首次构建需要下载基础镜像和依赖，耗时取决于网络。构建使用分层缓存，后续修改插件通常只需要重建 `dsh-web`。

检查状态：

```bash
docker compose ps
```

正常时应看到三个服务均为 `Up ... (healthy)`：

```text
dsh-workbench-postgres   ... (healthy)
dsh-workbench-server     ... (healthy)   127.0.0.1:3310->3210/tcp
dsh-workbench-web        ... (healthy)   127.0.0.1:8090->8080/tcp
```

检查后端健康接口：

```bash
curl -fsS http://127.0.0.1:3310/health
```

正常返回：

```json
{"database":"postgres","ok":true,"provider":"mock","service":"dsh-workbench-server","version":"0.1.0"}
```

### 3.2 访问网页端

**不要直接打开 `http://127.0.0.1:8090`。** DSH 根路径要求浏览器认证，直接访问会返回：

```text
dsh web authentication required; reopen the URL printed by dsh web.
```

首次访问、容器重启或 token 失效时，先查看启动日志：

```bash
docker compose logs dsh-web
```

找到包含当前 token 的地址，例如：

```text
dsh web: http://127.0.0.1:8090/?token=<敏感凭据>
```

把**完整地址**复制到浏览器打开。DSH 会验证 token、设置 HttpOnly Cookie，并跳转到：

```text
http://127.0.0.1:8090/
```

认证后，后续可以直接访问 `http://127.0.0.1:8090`，直到 Cookie 过期或 DSH 重启。

注意：

- 启动 URL 包含进程凭据，只能发给预期测试人员，不要贴进公开日志或文档；
- 每次重启 DSH 容器都会生成新 token，旧地址可能失效；
- DSH 同时信任 `localhost:8090` 和 `127.0.0.1:8090`，但为简化操作，统一使用 `127.0.0.1`；
- 浏览器必须能访问宿主机回环地址；不要在另一台机器上直接使用该地址。

### 3.3 Mock 登录

通过 token 认证后，工作台登录页应显示 8 个测试用户。选择用户并点击「以……身份进入」即可。

如果页面显示「没有可用的 Mock 用户」，先检查认证配置接口：

```bash
curl -fsS -b '<浏览器认证 Cookie>' http://127.0.0.1:8090/dsh-workbench/api/auth/config
```

正常情况下应返回 `provider: "mock"` 和 `mock.users` 数组，其中包含 8 个用户，但不能包含宿主机路径。

容器请求经过 Docker 网络转发后，BFF 看到的来源不是 `127.0.0.1`。修复前，插件会把 Mock 用户列表当作本机信息删除，导致登录页为空。当前实现只隐藏本机目录，保留 Mock 模式公开的测试用户名单。

### 3.4 停止与重启

停止但保留数据：

```bash
docker compose down
```

再次启动：

```bash
docker compose up -d
```

只重建并重启 DSH 网页端（例如修改了插件代码）：

```bash
docker compose build dsh-web
docker compose up -d dsh-web
```

只重启 DSH 网页端：

```bash
docker compose restart dsh-web
```

重启后重新按第 3.2 节获取 token 地址。

**不要日常使用 `docker compose down -v`。** 该命令会删除数据库、DSH 会话和用户需求目录。只有明确要从零清空测试环境时才使用。

## 4. 日常测试流程

### 4.1 修改插件代码后

服务端和网页端插件都使用 Docker 镜像构建，宿主机安装的 npm 依赖不会影响容器测试。

如果只修改插件 Host 代码或资源：

```bash
docker compose build dsh-web
docker compose up -d dsh-web
```

如果修改了 `plugin/src/*.js`，先在宿主机重新生成浏览器端产物，再构建镜像：

```bash
node plugin/build.mjs
docker compose build dsh-web
docker compose up -d dsh-web
```

如果修改了 Rust 服务端：

```bash
docker compose build workbench-server
docker compose up -d workbench-server
```

如果修改了 `.env` 中的运行环境变量：

```bash
docker compose up -d
```

### 4.2 冒烟验证

仓库不附带一键冒烟脚本，按以下步骤验证后端、DSH 认证、插件、8 个用户目录和数据卷边界。
以下命令在仓库根目录执行；PowerShell 中不需要 `MSYS_NO_PATHCONV`。

1. 构建并启动所需镜像，等待后端与网页端健康：

```bash
docker compose up -d --build
curl -fsS http://127.0.0.1:3310/health
docker compose ps
```

2. 从容器日志读取带 token 的完整地址，在浏览器中打开并完成认证：

```bash
docker compose logs dsh-web
```

3. 认证后检查 DSH 与插件健康状态：

```bash
curl -fsS -b 'dsh_web_session=<浏览器 Cookie>' http://127.0.0.1:8090/dsh-workbench/api/health
```

4. 检查登录配置包含 8 个 Mock 用户，且不暴露宿主机目录；逐个登录 8 个内置用户，
   在设置中确认默认顶级目录为 `/data/workbench/<userId>`。

5. 确认 DSH 容器没有宿主机目录挂载：

```bash
MSYS_NO_PATHCONV=1 docker inspect dsh-workbench-web --format '{{json .Mounts}}'
```

只应看到容器数据卷、tmpfs 等容器内挂载，不应出现仓库、`~/.dsh` 或用户目录的 bind mount。

### 4.3 插件回归测试

在宿主机执行 BFF 和单元测试：

```bash
node tests/bff-unit.mjs
node tests/host-bff.mjs
```

BFF 测试使用临时目录，不会读写容器中的正式测试数据。测试数量以当前运行结果为准。

### 4.4 Rust 单元测试（容器内）

宿主机缺少 Visual Studio C++ Build Tools 时，不要依赖宿主机 `cargo test`，直接使用 Docker 测试阶段：

```bash
docker build --target test \
  --build-arg DOCKER_REGISTRY_PREFIX=docker.m.daocloud.io/library/ \
  -t dsh-workbench-server:test server

docker run --rm dsh-workbench-server:test
```

如果 `.env` 没有使用镜像前缀，可省略 `--build-arg`。测试镜像共享构建缓存；通过数量以当前运行结果为准。

### 4.5 查看用户目录

列出 DSH 容器内已创建的用户顶级目录：

```bash
MSYS_NO_PATHCONV=1 docker compose exec -T dsh-web \
  sh -c 'find /data/workbench -mindepth 1 -maxdepth 1 -type d -printf "%f\n" | sort'
```

在 Git Bash 中，`MSYS_NO_PATHCONV=1` 用于防止 `/data/...` 被自动转换成本机 Windows 路径。PowerShell 中执行 `docker compose exec` 时不需要该变量。

## 5. 日志与故障排查

### 5.1 查看日志

```bash
docker compose logs -f workbench-server
docker compose logs -f dsh-web
docker compose logs -f postgres
```

检查容器状态和健康检查结果：

```bash
docker inspect dsh-workbench-web --format '{{json .State.Health}}'
docker inspect dsh-workbench-web --format '{{json .Mounts}}'
```

### 5.2 DSH 启动时报原生插件错误

现象：

```text
No usable native binding found for node-addon-require-builtin-linux-x64-gnu
```

原因：DSH 会把原生 `.node` 插件复制到临时目录再加载，而 Kiri 的 `/tmp` 默认使用 `noexec`。

当前 `docker-compose.yml` 已配置：

```yaml
tmpfs:
  - /tmp:exec,size=512m,mode=1777
```

修改后重建并重启：

```bash
docker compose up -d dsh-web
```

### 5.3 网页提示 authentication required

这是 DSH 根路径认证，不是工作台插件故障。确认访问的是 `docker compose logs dsh-web` 输出的**当前完整 token 地址**，而不是旧的 token 或直接访问根路径。

如果使用 token 地址仍然失败：

1. 确认访问端口是 `.env` 中的 `DSH_WEB_PORT`，默认 `8090`；
2. 确认容器状态为 `healthy`；
3. 清除该站点 Cookie 后，重新打开最新 token 地址；
4. 不要混用 `localhost` 和 `127.0.0.1` 的旧标签页，Cookie 按 authority 隔离。

### 5.4 登录页没有 Mock 用户

检查 `/dsh-workbench/api/auth/config` 是否包含 `mock.users`。如果为空：

1. 确认 `.env` 使用 `APP_ENV=development` 和 `WORKBENCH_AUTH_PROVIDER=mock`；
2. 确认 Postgres 中已经写入种子用户；
3. 重新构建并重启 `dsh-web`，确保使用当前插件代码；
4. 确认响应中没有误删整个 `mock` 字段。安全过滤只能删除本机目录，不能删除 Mock 登录名单。

### 5.5 容器一直 health: starting

### 5.5 原型或设计画布一直转圈、加载不出来

容器中的画布预览服务监听在容器随机端口，该端口没有映射到宿主机，浏览器无法连接。容器部署必须设置：

```dotenv
WORKBENCH_REMOTE_PREVIEW=1
```

当前 Compose 和 DSH Web Dockerfile 已默认开启。插件健康接口应返回：

```json
{"ok":true,"plugin":"dsh-workbench","remotePreview":true}
```

此时画布会通过工作台同源的打包接口获取 HTML，再放进沙盒 iframe 的 `srcdoc`，不再依赖容器随机端口。修改后执行：

```bash
docker compose up -d dsh-web
```

如果 `remotePreview` 仍为 `false`，先确认容器环境变量：

```bash
MSYS_NO_PATHCONV=1 docker compose exec -T dsh-web node -e \
  'console.log(process.env.WORKBENCH_REMOTE_PREVIEW)'
```

### 5.6 容器一直 health: starting

DSH 拒绝绑定 `0.0.0.0`，实际监听容器网卡地址，而不是 `127.0.0.1`。健康检查必须探测容器网卡地址，不能探测容器内的回环地址。

当前 Compose 健康检查通过 `hostname -i` 获取监听地址。可手动验证：

```bash
MSYS_NO_PATHCONV=1 docker compose exec -T dsh-web sh -c \
  "node -e \"fetch('http://' + require('child_process').execSync('hostname -i').toString().trim().split(/ +/)[0] + ':8080/').then(r=>console.log(r.status)).catch(e=>{console.error(e);process.exit(1)})\""
```

### 5.7 镜像下载或依赖下载缓慢

在 `.env` 中配置镜像源后重新构建：

```bash
docker compose build --no-cache workbench-server dsh-web
docker compose up -d
```

常用镜像源：

```dotenv
DOCKER_REGISTRY_PREFIX=docker.m.daocloud.io/library/
APT_MIRROR=mirrors.aliyun.com
CARGO_REGISTRY_MIRROR=rsproxy.cn
```

## 6. 验收清单

每次提测前至少确认：

- [ ] `docker compose ps` 中三个服务均为 `healthy`；
- [ ] `http://127.0.0.1:3310/health` 返回 `ok: true`；
- [ ] 使用最新 token 地址可以进入 `http://127.0.0.1:8090`；
- [ ] 登录页显示 8 个 Mock 用户；
- [ ] 选择不同用户后，顶级目录分别为 `/data/workbench/<userId>`；
- [ ] 第 4.2 节的健康检查、网页认证、插件健康、8 用户目录与卷边界检查全部通过；
- [ ] 插件单元测试和 BFF 回归通过；
- [ ] 修改 Rust 代码时，容器内单元测试通过；
- [ ] DSH 数据仅保存在命名卷，没有映射宿主机目录；
- [ ] 没有提交 `.env`、token、Cookie 或其他敏感信息。

更完整的业务验收数据和角色操作顺序见 [云汐测试](云汐测试.md)。
