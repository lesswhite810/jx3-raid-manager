# AGENTS.md

本文档为 AI 编码代理提供 JX3 Raid Manager 代码库开发规范。

## 1. 核心指引

### 1.1 必读文档

- 业务与架构上下文：`contexts/context.md`
- UI 与设计规范：`specs/design-tokens.md`
- 发版、Release Notes 、防乱码流程：见本文件第 9、10 节（`docs/` 目录不入库，流程要点已内联）

### 1.2 工作原则

- 先理解现有实现，再修改逻辑。
- 不臆造不存在的 Tauri 命令、API 或数据结构。
- 用户可感知的行为变更，要同时补验证结果或验证路径。
- 功能、Bug、版本变更时，同步更新 `README.md` 的「📋 更新日志」；该处**仅保留最近 5 个版本**，更早的版本块删除，完整历史以 `release-notes/` 与 GitHub Releases 为准。
- 发布相关变更时，同步更新 `release-notes/*.md`。

## 2. 常用命令

```bash
npm run tauri dev
npm run build
npm run tauri build
npm run tauri:bundle
npm run tauri:test-build
npm run test
npm run lint
npm run coverage
npm run release:notes -- v2.1.6 release-notes/v2.1.6.md
npm run version:prepare -- --next-patch-from 2.1.19
node scripts/sync-gitee-release.mjs --version 2.2.14 --assets-dir tmp/gitee-release-assets
```

- `npm run tauri build`：本地默认只生成可执行文件，不打安装包。
- `npm run tauri build`：本地默认只生成可执行文件，不打安装包；同时会启用快速本地 release 配置（incremental、较高 `codegen-units`、`rust-lld`、`lto=false`、`strip=false`）以缩短反复构建时间。生产构建（CI / `JX3_TAURI_FULL_LOCAL_BUILD=1`）会使用 `Cargo.toml` 中 `[profile.release]` 的 `lto="fat"` + `strip="symbols"` + `codegen-units=1` 完整优化。
- `npm run tauri:bundle`：本地显式生成 NSIS 安装包。
- `npm run tauri:test-build`：测试版构建（`--features test-build`）。仅测试版把「苍生铸世」赛季的预制副本转成可编辑/可删除的公告来源副本，并使用独立数据目录 `~/.jx3-raid-manager-test`；正式构建不受影响。测试版删过的预置副本记在 `test_seed_removed` 表，重启不会复活。
- `npm run version:prepare -- --next-patch-from 2.1.19`：将版本号推进到下一个补丁版本，并自动生成新的 Release Notes 模板。
- GitHub Release 工作流使用 `gh release create` / `gh release upload` 上传资产，避免依赖 Node 20 的第三方 action。
- GitHub Release 工作流启用 `Swatinem/rust-cache@v2` 缓存 Rust 依赖，加速构建。
- CI 工作流（`.github/workflows/ci.yml`）在 PR 和 push 到 master 时运行前端 `npm run lint` + `npm build` + `npm test` + 设计规范合规扫描，以及 Rust `cargo check --release` + `cargo test --release` 作为质量门禁。
- ESLint 采用 flat config（`eslint.config.js`），规则当前全部为 `warn`，`npm run lint` 用 `--max-warnings 9999` 保证不因存量告警阻断 CI；新增代码不应引入新的 `error` 级问题。
- Release 工作流在构建前会跑 `npm test`，并在版本一致性校验中比对 `src-tauri/Cargo.lock` 的版本号；源码镜像步骤显式绑定仓库 Secret `GITEE_PUSH_URL`，在自动推进下一个补丁版本后同步 `master` 与 GitHub tags。正常 Release 缺少该 Secret 时会跳过镜像并提示；配置后同步失败会使 workflow 失败。
- 可通过 `.github/workflows/gitee-mirror.yml` 的手动工作流独立补同步源码镜像，无需重新构建或发布应用；手动运行必须配置 `GITEE_PUSH_URL`。默认保留 Gitee 独有标签，只有显式启用 `prune_tags` 才会删除；同步后校验两端 `master` SHA、GitHub 所有标签的对象 SHA 和剥离后的目标 SHA，并单列 Gitee 独有标签。
- 如需本地验证完整 release 配置，可临时设置环境变量 `JX3_TAURI_FULL_LOCAL_BUILD=1` 后再执行 `npm run tauri build`。

## 3. 前后端通信约定

- 前端通过 Tauri `invoke` 与 Rust 后端通信。
- 前端 `services/db.ts` 对外使用 camelCase，Rust 命令使用 snake_case。
- 修改 `services/db.ts` 、目录扫描、数据删除等功能前，先确认 `src-tauri/` 中对应能力存在。
- 如需 IPC 联调，以 `services/db.ts` 的 invoke 封装为入口逐个验证命令。

## 4. 开发规范

### 4.1 TypeScript / React

- 优先使用 `interface` 定义对象类型。
- 优先使用 `enum` 定义固定值集合。
- 严禁 `as any`、`@ts-ignore`、`@ts-expect-error`。
- 组件优先使用函数组件和命名导出。
- 列表渲染前做数组安全检查，异步加载处理空状态与失败状态。
- Hooks 、工具函数、组件命名保持与现有仓库风格一致。

### 4.2 命名规则

- 组件：PascalCase，例如 `ConfigManager.tsx`
- Hooks：camelCase 且以 `use` 开头
- 工具函数：camelCase
- 常量：UPPER_SNAKE_CASE
- Rust 命令：snake_case
- CSS 变量：kebab-case

### 4.3 本地化

- 所有面向用户的 UI 文本必须使用简体中文。
- 日志、Toast、提示文案、Release Notes 更新后，都要确认没有中文乱码。

## 5. 样式规范

### 5.1 总体视觉方向

- 保持当前扁平、简洁、本地工具型的产品风格。
- 避免引入过重的卡片阴影、强烈渐变、发光特效和不必要的装饰元素。
- 新组件或重构时，优先延续现有颜色体系和交互约定。

### 5.2 Tailwind / 语义色

- 优先使用语义化 class，例如 `bg-surface`、`text-muted`、`border-base`。
- 避免直接使用原始色值取代设计系统中的语义色。
- 如果需要新增颜色约束，优先更新 `specs/design-tokens.md`，再改 UI 实现。

### 5.3 卡片、容器与阴影

- 卡片和容器优先使用单色背景与轻边框表达层次。
- 禁止默认引入重阴影，例如 `shadow-lg`、`shadow-xl` 类大强度阴影。
- 禁止把线性渐变当作默认卡片背景方案。

### 5.4 状态颜色与标签

- 收入、正向结果、通用激活状态优先使用 `ds-success` 系（`specs/design-tokens.md` §1.4）。
- 支出、警示、已用状态优先使用 `ds-warning` 系。
- `red` 系仅用于删除操作、错误提示和高风险警告。
- 多选 Tag 、筛选项、状态切换组件的激活色优先统一到 `ds-success` 系，不要在不同模块自由发散新颜色系统。
- 旧文档中的 `emerald` / `amber` 是 v2.2.0 迁移前的历史写法（全仓仅剩少量未迁移处），**新写代码一律用 `ds-success` / `ds-warning`**。

### 5.5 收入 / 支出图标规则

- 收入优先使用 `TrendingUp`。
- 支出优先使用 `TrendingDown`。
- 不要自行用其他箭头或圆形箭头图标替代这套语义。
- 收入图标与文本颜色优先使用 `ds-success`，支出优先使用 `ds-warning`。

### 5.6 图标克制

- 图标服务于信息传达，不要为了装饰而加入冗余图标。
- 文本已经足够清晰时，不要再额外附加无功能性图标。

### 5.7 已知样式注意事项

- 历史上 `tailwind.config.js` 的 `colors.base` 会生成 `.text-base { color }`，与内建 `text-base`（font-size: 1rem）撞名，导致 `text-base` 单独使用时被误染色。该问题已于 2026-11-08 在配置层修复：移除 `colors.base`，并由显式的 `backgroundColor.base` / `borderColor.base` / `ringColor.base` / `ringOffsetColor.base` 提供各色系的 `base` 工具类（`divideColor` 继承 `borderColor`）。**`text-base` 现已恢复为纯字号语义，可正常使用。**
- 修改 `tailwind.config.js` 的颜色键时，切勿再把 `base` 放回 `theme.extend.colors`；如需 `*-base` 颜色类，请改用对应的按用途配置键（如 `backgroundColor.base`）。
- 仓库中现存的 `text-[1rem]` 写法是撞名时期的历史绕行，等价于 `text-base`，保留即可，无需批量回改。

## 6. 数据与错误处理

- 异步操作统一使用 `try/catch`。
- 用户可感知的失败要有中文提示。
- 保存、删除、扫描、迁移等操作要同时覆盖成功、失败和跳过路径。
- 目录扫描、账号删除、角色删除等功能更改时，要同步关注日志文案和路径兼容性。
- 跨角色同步的回滚标记（V18+）存储于 SQLite `char_sync_rollback_marks` 表，由后端 CRUD 命令管理；前端不读写 localStorage。该功能随 v2.2.2 首次发布，不存在历史 localStorage 数据，因此不做迁移。

## 7. 目录结构

- `components/`：React 组件
- `contexts/`：React Context 与上下文说明
- `hooks/`：自定义 Hooks
- `services/`：业务逻辑与数据访问
- `utils/`：纯工具函数
- `data/`：静态数据
- `release-notes/`：正式 Release Notes
- `scripts/`：发布和维护脚本
- `src-tauri/`：Rust 后端与 Tauri 配置

## 8. Git 与提交规范

- 提交信息使用中文。
- 推荐格式：`类型: 描述`。
- 示例：`feat: 新增账号目录删除能力`、`fix: 修复游戏目录兼容逻辑`、`docs: 更新发布流程说明`。
- 不要把无关的历史噪音文件状态混入当前提交。

## 9. 发版与版本规则

### 9.1 版本一致性

- 发版前必须同步 git tag、`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`。
- GitHub Actions 已增加发版前版本一致性校验。
- **禁止未发布推高版本号**：本地 `npm run version:prepare` 会先检查当前 `package.json` 版本号是否已有对应 git tag（`v<version>`），未发布时拒绝推高版本。补救时可显式传入 `--force` 绕过。CI 自动推进（`Prepare next patch version`）只在 tag 成功发布后才执行，不会产生占位版本。

### 9.2 Release Notes

- 正式 Release Notes 存放在 `release-notes/`。
- Release Notes 必须站在用户角度书写，不要只写内部实现。
- **只写用户能感知的变化**：每条都要能让用户对照出自己的操作或看到的现象。以下内容一律不写：
  - 代码层实现：调用哪个接口、异步还是同步、状态怎么提交、样式类名、组件库行为、唯一索引/数据库结构、文件内部格式。
  - 内部命名与技术名词：字段名、函数名、表名、快照/迁移/序列化等术语。
  - 具体数值指标：对比度比值、字节数、刷新耗时等（除非用户能在界面上直接读到）。
  - 正确写法是「现象 + 用户能得到什么」：先写用户遇到的问题，再写现在会怎样；验证方式写成用户能做的动作。
- `README.md` 的「📋 更新日志」与 `release-notes/` 遵循同一套写法，两处同一版本列出的条目应一一对应（README 可更简短，不要求逐字相同）。
- Release Notes 只写两类信息：`新增需求`、`修复 bug`。没有对应内容的栏目不要写。
- 错误发版必须明确告知用户“不要下载使用，请改用哪个版本”。
- GitHub release 工作流成功后，会自动把仓库版本推进到下一个补丁版本，并生成新的空白 `release-notes/v<next>.md` 模板。
- `workflow_dispatch` 重发已有版本时，会复用现有 tag 与 `release-notes/v<version>.md`，不会删除 tag 或用空模板覆盖发布说明。
- 如果目标 GitHub Release 已存在，工作流会改为刷新正文、解除 draft / prerelease 状态并重新上传资产。
- `workflow_dispatch` 手动重发时，会使用当前分支的代码和发布说明构建，不再从旧 tag checkout，避免重发时把已修复的流程和说明回退。
- 如果 Release 中残留了历史错误命名的旧资产，工作流会在重发时先删除旧资产，再上传正确命名的新资产。

### 9.3 发布资产

- 推荐安装版资产使用 `JX3RaidManager_<version>_x64-setup.exe`。
- 便携版资产使用 `JX3RaidManager_v<version>.exe`。
- Windows 安装器定制统一维护在 `src-tauri/nsis/hooks.nsh` 与 `src-tauri/nsis/SimpChinese.nsh`，不要额外维护整份 `installer.nsi` 模板。
- 发现历史 release 资产挂错时，先移除错资产，再在 notes 中给用户明确说明。
- 自动更新发布依赖仓库 Secrets：`TAURI_PRIVATE_KEY`、`TAURI_PRIVATE_KEY_PASSWORD`、`TAURI_PUBLIC_KEY`。
- 如果自动更新启用了 Gitee 回退源，同步配置 `GITEE_PUSH_URL`，可选配置 `GITEE_REPO`、`GITEE_ASSETS_BRANCH`。
- 源码镜像使用仓库 Secret `GITEE_PUSH_URL`；Release 工作流需显式传入该 Secret，并在版本自动推进后同步 `master` 与 GitHub tags。缺少 Secret 时正常 Release 会跳过，手动补同步工作流则会失败提示配置要求。
- 源码镜像可由 `.github/workflows/gitee-mirror.yml` 单独触发，无需构建应用。默认保留 Gitee 独有标签；仅在确认需要清理时显式设置 `prune_tags=true`。同步后确认两端 `master` SHA、GitHub 所有标签的对象 SHA 和剥离后的目标 SHA 一致，并单列 Gitee 独有标签。仅同步 `master` 与标签，禁止用 `git push --mirror` 删除 `updater-assets` 等其他分支。
- 自动更新发布后要确认 release 中包含 `latest.json`，不要只检查安装包和 `.sig`。
- 自动更新相关资产标签保持一致：`latest.json` 显示“自动更新元数据”，`.sig` 显示“自动更新签名文件”。
- 便携版不支持应用内自动更新，更新弹窗只打开 Gitee 发行版页面，因此每个版本都由 `mirror-code` 任务调用 `scripts/sync-gitee-release.mjs` 在 Gitee 自动创建发行版，并上传 `_x64-setup.exe`、`.sig`、便携版 `JX3RaidManager_v<version>.exe` 与 `latest.json`。Gitee 上没有对应发行版时，该页面会 404，便携版用户拿不到下载。
- Gitee 会对 raw 文件与发行版正文做内容审核：命中审核词（例如网络加速客户端名称）时 raw 会直接返回 HTTP 451，客户端更新检查失败。`scripts/giteeReleaseNotes.mjs` 会在生成 Gitee 通道 `latest.json` 与发行版正文前自动替换这些表述，写入发布说明时应尽量使用“网络加速工具”“系统网络设置”等中性说法。
- 国内用户可能无法访问 GitHub，Gitee 通道必须可用：更新清单使用 `https://gitee.com/<repo>/raw/updater-assets/updater/latest.json`，安装包使用同分支的 raw 链接（Gitee raw 免登录只支持 10MB 以内的文件，便携版因此只能挂在发行版附件里）。

## 10. 中文防乱码规则

- 不要用 PowerShell 直接写中文文件内容。
- 不要把中文 Release Notes 直接作为 GitHub CLI 参数。
- 写中文内容时，优先使用 Node 脚本并显式指定 `utf8`。
- 更新 GitHub Release Notes 时，统一使用 `npm run release:notes -- <tag> <notes-file>`。
- 如果文件疑似乱码，先用 Node 按 UTF-8 读取确认，再决定是否修复。
- 如需生成中文内容文件，尽量使用仓库内脚本或 UTF-8 文件模板，不要现场拼接 PowerShell here-string。

## 11. 代理执行要求

1. 修改前先理解现有实现，不要臆造不存在的能力。
2. 涉及用户可感知的变更，优先补充验证结果或验证方法。
3. 发现乱码时，先区分"文件本体损坏"和"终端显示编码问题"。
4. 涉及发布流程、Release Notes 、资产更新的操作，以本文件第 9、10 节与 `.github/workflows/` 中的实际工作流为准。
5. 如果修改了发布相关脚本或流程，同步更新 `AGENTS.md`。

## 12. Rust 编译告警处理

### 12.1 前端配置字段的 dead_code 告警

当 Rust 结构体中某些字段仅被前端使用、后端不直接引用时，编译器会报 `dead_code` 告警。**不要删除这些字段**，而应使用 `#[allow(dead_code)]` 注解。

**适用场景**：数据结构在前后端之间共享，后端仅负责序列化/反序列化，实际业务逻辑在前端。

**示例**：
```rust
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kungfu {
    pub id: i32,
    pub name: String,
    // 前端展示配置字段（后端当前仅用于数据序列化一致性）
    #[allow(dead_code)]
    pub icon_id: i32,
    #[allow(dead_code)]
    pub color: String,
    #[allow(dead_code)]
    pub text_color: String,
    #[allow(dead_code)]
    pub border_color: String,
    #[allow(dead_code)]
    pub short_name: String,
}
```

### 12.2 验证方法

修复后运行 `cargo build` 确认无告警：
```bash
cd src-tauri && cargo build
```。
