# How to Use

本修改版基于 [170-carry/codex-tools v3.3.4](https://github.com/170-carry/codex-tools/tree/v3.3.4)。详见[本仓库的主要改动](README.md#来源与改动)。

## 1. 使用前准备

- 安装并打开 `Codex Tools`。Windows x64 用户可下载[本仓库的安装包](https://github.com/barry951159-cloud/codextools/releases/latest)。
- 准备好一个或多个 Codex 账号
- 如果要使用编辑器联动或 API 反代，先确保本机已经安装对应工具

## 2. 导入账号

应用启动后，先把账号导入进来。支持以下几种方式：

- OAuth 登录导入
- 在 Codex 的「添加账号」中选择「邮箱密码 + 2FA」，按 `邮箱----密码----Base32密钥` 的格式每行填写一个账号，点击「登录并导入」。请在各自的登录窗口完成人机验证和授权确认。
- 在「添加账号」中选「批量导入」，选择本工具导出的 ZIP，点击「开始导入」，无需解压。支持新旧版备份，也可同时选择多个 `auth.json`、`accounts.json` 或文件夹。可以分次追加，同名文件会分别编号。

新版 ZIP 仅保存登录凭据和中转账号所需的服务地址、模型名与 API Key，不包含本机路径、全局设置、备注或用量。ZIP 未加密，请妥善保管。

短信服务默认使用 SMSPool，也可切换到 5SIM。登录需要新增手机号时，应用会通过所选平台自动购号。号码不可用或短信超时后可能再次下单，费用由平台收取。5SIM 自动购号仅支持 Windows。

**请勿分享本地配置和备份。** 保存登录配置后，`credential-accounts.txt` 会以明文保存邮箱、密码和 2FA 密钥。保存短信服务密钥时，`smspool.json` 以明文保存 SMSPool API Key，Windows 上的 `fivesim.json` 使用系统加密保存 5SIM Token。

导入完成后，应用会保留你当前机器上的登录状态，不会直接覆盖正在使用的账号。

在账号列表中搜索或筛选后，点击「批量删除」，逐项勾选或全选当前结果，再确认删除。同一账号的不同套餐可分别勾选。删除会从本机账号库移除所选项。已配置自动部署的远程反代会同步更新。

## 3. 查看账号用量

导入后，先刷新一次账号列表和用量信息。

你可以在界面中看到：

- 每个账号的 `5h` 用量
- 每个账号的 `1week` 用量
- 当前账号计划类型

这一页主要用来判断哪个账号还有可用额度。

## 4. 切换账号并启动 ChatGPT / Codex

确认目标账号后，可以直接执行切换。

常见流程是：

1. 在账号列表中选择一个可用账号
2. 点击切换或启动按钮
3. 等待应用把本机环境切换到对应账号
4. 如果本机装了编辑器，也可以按需触发联动重启

程序会优先启动新版 ChatGPT App，同时兼容旧 Codex App；如果找不到桌面应用，会自动尝试回退到 `codex app`。

如需提前启动某个账号的 5h 用量窗口，可在账号详情的快捷操作中选择“激活 5h 窗口”。程序会先刷新用量，只有窗口尚未激活且周额度未耗尽时才发送请求。设置页可为指定账号开启自动预热，默认关闭。自动预热在成功后 5 小时内或失败后 10 分钟内不会重复发送。

每个账号按本机日期计算，手动与自动预热共用记录。每天首次预热使用 `gpt-6.2-sol`，推理强度为 `medium`，发送 `画一个鹈鹕骑车2d动画svg，你不需要任何测试。` 当天后续预热发送 `hello`。生成动画会消耗账号额度。账号列表会显示返回的 SVG，点击缩略图可放大查看动画和生成日期。

点击账号行末的“生成 SVG”可随时发送同一指令，不改变每日预热记录。ChatGPT 账号使用上述模型和推理强度，API 中转账号使用该行配置的模型。“批量生成 SVG（仅 Plus）”同时向完整列表中的 Plus 账号发送请求，不受搜索和筛选影响，同一账号只发一次。按钮显示已完成数和总数，每个账号完成后立即更新预览、本地完成时间和耗时。失败时保留原图，悬停在该行的错误信息上可查看详情和失败时间。

## 5. 使用 API 反代

本地 API 反代默认随应用启动。可在「API 反代 → 本地服务」切换「默认启动」，升级时保留已有设置。

基本流程：

1. 打开应用中的 API 反代面板
2. 确认端口，如需修改请先停止服务
3. 如果服务尚未运行，点击「启动 API 反代」
4. 复制界面里显示的 `Base URL` 和 `API Key`
5. 在你的客户端中填入这些参数

启动后，本地会提供 `/v1` 兼容接口，并自动从账号池里选择可用账号转发请求。

注意：

- 本机直连客户端可以直接使用本地 `Base URL`
- Codex App/CLI 可以在反代面板点击“切到本机反代”，需要恢复时点击“恢复正常地址”
- 如果 Codex App/CLI 通过 wrapper、app bind、CC Switch 或自定义 provider 指向这个 `Base URL`，运行中账号轮换在反代层完成，不需要关闭 Codex App/CLI
- 负载均衡选择“逐个”时，带有稳定 session key 的同一会话会优先复用同一账号，额度或鉴权失败后再切到下一个账号
- 选择“优先级”时，优先使用周额度重置日期最早的可用账号。日期按本地时间计算，同日重置时采用“平均”模式。日期未知的账号排在后面，按列表顺序选择
- `Cursor` 这类可能由服务端代发请求的客户端，不一定允许访问 `127.0.0.1` 或私网地址
- 如果 Cursor 报 `ssrf_blocked`，请改用 `cloudflared` 暴露出来的公网地址，或使用远程 Linux 反代

详细说明可参考 [docs/api-proxy.md](docs/api-proxy.md)。

如果你要通过 CC Switch 管理 Codex provider，也可以直接接本工具的反代：

- 在 CC Switch 的 **Codex 自定义 provider** 中填写本工具显示的 `Base URL`
- `Base URL` 填到 `/v1` 为止，例如 `http://127.0.0.1:8787/v1`
- `API Key` 使用本工具生成的代理 `sk-...`
- `wire_api` 选择 `responses`

如果你要接 Anthropic Messages 兼容客户端，可以直接请求：

- 地址：`http://127.0.0.1:8787/v1/messages`
- Key：`x-api-key: sk-...`
- 版本：`anthropic-version: 2023-06-01`

这里的 `2023-06-01` 是 Anthropic API version，不是模型版本日期。

更完整的配置示例见 [docs/api-proxy.md](docs/api-proxy.md) 里的“通过 CC Switch 接入 Codex”。

## 6. 可选：使用 CLI/TUI 管理账号

如果你要在终端里管理账号，或想把账号切换、导入导出、诊断接进脚本，可以使用 `ctc`。

以下命令安装原项目发布的 CLI。如需本仓库的导出功能改动，请[从源码构建](README.md#build-cli)。

```bash
npm i -g @170-carry/ctc
```

安装后执行：

```bash
ctc list --json
```

不想全局安装时，也可以直接运行：

```bash
npx @170-carry/ctc list --json
```

常用命令：

| 命令 | 用途 |
| --- | --- |
| `ctc list --json` | 列出账号，输出 JSON |
| `ctc list --refresh --json` | 刷新用量后列出账号 |
| `ctc switch 1 --json` | 切换到第 1 个账号 |
| `ctc switch --best --launch` | 自动选择余量更合适的账号，并启动 `codex app` |
| `ctc login --label work` | 调用官方 `codex login`，登录后导入账号 |
| `ctc import ./auth.json --json` | 导入账号 JSON |
| `ctc import ./accounts-dir --json` | 导入目录里的账号 JSON |
| `ctc import --current --json` | 导入当前 `~/.codex/auth.json` |
| `ctc export ./accounts.json --json` | 导出账号凭据和中转连接信息 |
| `ctc export --json` | 将含明文凭据的 JSON 输出到终端 |
| `ctc delete 1` | 删除第 1 个账号（交互确认，`--yes` 跳过） |
| `ctc delete <id> --yes` | 按 `ctc list --json` 中的内部 id 删除账号并跳过确认 |
| `ctc usage --cached --json` | 查看本地缓存用量 |
| `ctc doctor --json` | 检查本地环境和账号库 |
| `ctc report --json` | 输出完整诊断报告 |
| `ctc tui` | 打开终端选择器，选择账号后切换 |
| `ctc ui` | 打开已安装的 Codex Tools 桌面应用 |

注意：

- `switch` 会写入本机 `~/.codex/auth.json` 和 `~/.codex/config.toml`
- `--json` 适合脚本读取，不需要解析普通文本
- `--data-dir <目录>` 可以指定账号库位置，适合测试、备份和多环境切换
- `login` 会直接运行官方 `codex login`，需要在可交互终端里使用
- `tui` 也需要在可交互终端里使用
- `ui` 需要本机已经安装 Codex Tools 桌面应用；npm 包负责打开应用，不负责安装 `.app` 或 `.exe`

## 7. 日常使用建议

- 新增账号后先刷新一次用量
- 在调用失败或额度不足时，优先切换到余量更高的账号
- 如果长期需要外部工具接入，可以保持 API 反代开启
- 如果要暴露给外网使用，可以再配置 `cloudflared`

## 8. 一句话总结

打开应用 -> 导入账号 -> 刷新用量 -> 选择账号 -> 切换并启动 -> 按需接入 API 反代；需要脚本化时使用 CLI/TUI。
