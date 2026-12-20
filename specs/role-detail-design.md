# 角色详情页设计方案

> 适用范围：从「概览」页的角色名称进入的单个角色详情界面。
> 本文档只描述信息架构、布局、视觉与交互，供前端实现参考；不新增任何后端命令。
> 2026-12-17 更新：按用户追加需求「我希望该界面展示我的装备」，装备从可选弹窗入口升级为页内正式区块（见 §1.2、§2.2、§3.5、§4.5、§5、§6.5）。
> 风格基线：`specs/design-tokens.md`（扁平、单色底 + 轻边框、`ds-success` / `ds-warning` 语义色、图标克制）。

---

## 0. 入口现状与进入方式

### 0.1 现状核对（实现前必读）

- `components/Dashboard.tsx` 当前**没有角色表格**，页面上出现角色名的位置只有两张卡片：
  - 「本期欧皇」`Dashboard.tsx:356` → `luckyRole.roleName`
  - 「本期败家子」`Dashboard.tsx:388` → `bigSpender.roleName`
  这两处即「角色名称单元格」，是本方案的进入入口。
- 两张卡片的角色聚合由 `luckyRole`（`Dashboard.tsx:206-243`）与 `bigSpender`（`Dashboard.tsx:245-296`）用 `Map<string, { roleName; server; totalGold | totalExpense }>` 计算，Map 的 key 是 `r.roleId || r.accountId`，但**返回值里没有保留 roleId / accountId**。进入详情需要这两个 id，所以要先改聚合结构（见 §6.1）。
- 概览的子页面（收益概览 / 玄晶统计 / 试炼翻牌）都用 App 级布尔开关切换，并渲染在 `activeTab === 'dashboard'` 分支里（`App.tsx:1055-1095`）。角色详情沿用同一模式，不新开顶部 Tab。

### 0.2 进入路径

```
概览页
 └─ 「本期欧皇」/「本期败家子」卡片
     └─ 角色名称（可点击文本，带 hover 下划线 + 标题提示「查看角色详情」）
         └─ onShowRoleDetail({ roleId, accountId })  →  App 记录 selectedRoleDetail
             └─ dashboard 分支渲染 <RoleDetail … onBack={() => setSelectedRoleDetail(null)} />
```

- 点击目标只放在**角色名**上，不放整张卡片，避免和卡片上「金币收益 / 总支出」的阅读冲突。
- 键盘可达：角色名用 `<button type="button">` 渲染（不是 `div onClick`），Tab 可聚焦、Enter / Space 触发。
- 「暂无数据」时（`roleName === '暂无数据'`）不渲染为可点击。

### 0.3 返回方式

- 头部左侧 `ArrowLeft` 按钮：`p-2 hover:bg-base rounded-tag transition-colors`，`aria-label="返回概览"`（圆角按 `design-tokens.md` §2.1，按钮一律 `rounded-tag`）。
- Windows 约定：`Esc` 返回概览（桌面工具型应用的通用预期；与弹窗 `Esc` 关闭不冲突，因为本页是页面而非弹窗）。
- 返回后恢复用户离开概览时的统计周期（`dashboardStatsPeriod` 由 App 持有，不会被重置）。

---

## 1. 信息架构

### 1.1 数据来源（除装备走现有 IPC 命令外，其余均为现有前端状态，不新增命令）

| 区块 | 字段 | 来源 |
|---|---|---|
| 角色基础信息 | `name` `server` `region` `sect` `martial` `equipmentScore` `level` `disabled` | `accounts[].roles[]`（`types.ts` `Role`） |
| 所属账号 | `accountName` `type`（OWN / CLIENT） `disabled` `notes` | `accounts[]`（`types.ts` `Account`） |
| 团队副本记录 | `raidName` `date` `goldIncome` `goldExpense` `hasXuanjing` … `bossNames` `source` `status` `isScrapsBoss` `scrapsValue` `scrapsExpense` `notes` | `records`（`RaidRecord`），按 `roleId` 过滤 |
| 百战记录 | `date` `goldIncome` `goldExpense` `notes` | `baizhanRecords`（`BaizhanRecord`），按 `roleId` 过滤 |
| 试炼记录 | `date` `layer` `bosses` `draws[]` `flippedIndex` `status` | `trialRecords`（`TrialPlaceRecord`），按 `roleId` 过滤 |
| 装备（套装 / 部位 / 属性） | `suits[].items[]`（`slotIndex` `name` `star` `qualityLevel` `strength` `maxStrength` `attributes[]` `gemSockets[]` `feaEnchantLines[]` `permanentEnchantText` `temporaryEnchantText` `setName` `setActive` `setEffects[]` …）、`scores[]`、`wornSuit`、`forceName`、`level` | **异步**：`getRoleEquipment(gameDirectory, roleName, serverName)` → 现有命令 `get_role_equipment`（`src-tauri/src/mingyi/equipment_library.rs:1113`），读取茗伊插件本地库 `equip_stat.v4.db`；图标经 `getRoleEquipmentIconUrls` 向 jx3box 反查（联网，可失败） |
| 统计周期 | 本周 / 本赛季 / 全部 | `dashboardStatsPeriod` + `db.getCurrentSeason()`（与 `Dashboard.tsx:59-69` 同口径） |

过滤口径与概览保持一致：`source === 'auto' && (status === 'pending' || status === 'rejected')` 的团队副本记录不计入统计（`Dashboard.tsx:77`），但在「记录明细」中可以用 `ds-warning` 标签显示为「待确认」（见 §1.3）。

### 1.2 区块与优先级

| 优先级 | 区块 | 目的 | 默认展示 |
|---|---|---|---|
| P0 | 头部：角色身份 + 返回 | 一眼确认「我在看谁」 | 始终 |
| P0 | 装备（配装方案：套装切换 + 摘要卡 + 装备行列表，行内展开详情） | 回答「我穿的是什么、属性如何」（用户明确要求） | 始终；读取中 / 无记录 / 失败按 §4.5 分别展示，不影响其它区块 |
| P0 | 收支概览（总收入 / 总支出 / 净收入） | 回答「这个角色赚了多少」 | 始终 |
| P1 | 收支趋势（按周聚合柱状图） | 回答「什么时候赚的」 | 始终 |
| P1 | 来源构成（团队副本 / 百战 / 试炼 三行） | 回答「钱从哪里来」 | 始终 |
| P2 | 团队副本进度（各副本状态，**固定按副本自身的当前 CD 窗口判定，不随统计周期切换**） | 回答「这一轮 CD 还剩什么没打」 | 始终 |
| P2 | 稀有掉落 | 回答「出了什么好东西」 | 有数据时 |
| P3 | 试炼之地摘要 | 补充信息 | 有数据时 |
| P3 | 记录明细（合并列表，最近 20 条 + 加载更多） | 下钻核对 | 始终 |

**不做的事**（避免臆造能力）：

- 不展示「在线状态 / 最近活跃」：`RoleActiveState` 类型存在，但 App 层没有按角色持有的状态，需要新增调用链；若后续需要，标注为「待接入」。
- 不展示「侠行值」：茗伊快照由 `RaidCdOverview` 内部拉取，不在 App 状态里。
- 装备区块**不**展示「更新时间」：`RoleEquipmentDetail` 没有时间戳字段，数据是茗伊插件在游戏内登录时写入的快照，只能用固定副标题说明来源（见 §2.2）。
- 装备区块**不**推算五行石等级：`gemSockets.iconFrame` 是游戏在该孔前显示的图标编号，直接拼成图片地址显示（§7.3），不做等级映射，也不从 `diamond_enchant` 编码反推等级（该编码未破解，`equipment_library.rs:783-796`）。
- 装备区块**不**在本地推算附魔名称：五彩石、大附魔、小附魔的名称按 ID 向魔盒 `/enchant/primary` 批量查询（§7.1 补记）；离线或查不到时回退显示简化效果短词。
- 装备区块**不**截断任何装备信息：不使用 `truncate` / `line-clamp` / 省略号，不用「×N」代替逐条展示（规则见 §2.2「完整展示规则」）。
- 装备区块**不**展示角色最终属性（会心 / 破防 / 无双百分比，气血 / 攻击力 / 防御 / 御劲 / 化劲）、门派大字、秘境 / 对抗评分：本地没有任何数据来源（逐项对照见 §2.3），左栏改为「基础属性加成 / 战斗属性加成」，分组名明确写「加成」，不做等级 → 百分比换算。
- 装备区块**不**提供「生成图片」「本地相册」：没有对应的后端命令，本方案也不新增；也不放角色立绘占位图。
- 不做角色编辑 / 删除：那是账号管理页的职责，本页只读。

---

## 2. 布局方案

桌面端（`md:` 及以上）宽度下采用「头部全宽 + 12 栏栅格」，内容区纵向滚动，与 `Dashboard.tsx:344` 的 `flex-1 min-h-0 overflow-y-auto` 容器一致。

```
┌──────────────────────────────────────────────────────────────────────────┐
│ [←] 角色名·服务器   [心法图标 心法名] [装分 123,456] [Lv.130] [代清]        │  头部（P0）
│     所属账号：账号名 · 最近记录：2026-12-14            [本周|本赛季|全部]  │
├──────────────────────────────────────────────────────────────────────────┤
│ 配装方案 [1][2][3][4]（穿戴中）                     茗伊装备库 [↻]  │  装备（P0，span 12）
│ ┌──────────────────────┬─────────────────────────────────────────────┐ │
│ │ [心法] 惊羽诀         │ [图] 羽昭残夜            精炼 6/6     武器    │ │
│ │ 等级 130 · 12 / 13    │      品质等级 1280 · 装备分数 1,532（…）      │ │
│ │ 装备分数             │ 属性  体质提高 579 (+43) · 力道提高 326 (+12) …│ │
│ │  23,603              │ 五行石 [孔] 外功会心等级提高 26  [孔] 力道提高？（空孔）│ │
│ │ 基础属性加成         │ 五彩石 [石] 外功会心等级提高 52 · …            │ │
│ │  体质        579(+43)│ 小附魔 外功攻击        大附魔 破防                         │ │
│ │ 战斗属性加成         │ 四列紧凑装备行（点击整行展开：套装 · 推荐心法 · 外观）  │ │
│ │  外功会心等级 381(+52)│ [图] 下一件装备（信息分区与上一行相同）         │ │
│ │  外功攻击   1,204    │                                             │ │
│ │  （左栏：摘要卡）     │  （右栏：装备行列表，每行完整信息）              │ │
│ └──────────────────────┴─────────────────────────────────────────────┘ │
├───────────────────────────────┬──────────────────────────────────────────┤
│ 收支概览（span 5）             │ 收支趋势（span 7）                       │
│ ┌─────────┬─────────┬───────┐ │  按周聚合 · 收入 / 支出 双柱             │
│ │总收入    │总支出    │净收入  │ │  ▇  ▇  ▇                                │
│ │↑ 1.2砖  │↓ 3,000  │1.1砖  │ │  ▇  ▇  ▇  ▇                              │
│ └─────────┴─────────┴───────┘ │            （Recharts，空数据时见 §4.2） │
├───────────────────────────────┴──────────────────────────────────────────┤
│ 来源构成（span 4）             │ 团队副本进度（span 8）                    │
│ 团队副本   12 次   ↑ 1.0砖     │ ┌────────┐┌────────┐┌────────┐          │
│ 百战异闻录  3 次   ↑ 2,000     │ │洛阳之战 ││夜守孤城 ││试炼之地 │          │
│ 试炼之地   2 次   （无收支）   │ │ 已清   ││ 部分清 ││ 未清   │          │
│                               │ └────────┘└────────┘└────────┘          │
├───────────────────────────────┬──────────────────────────────────────────┤
│ 稀有掉落（span 4）             │ 试炼之地摘要（span 8）                   │
│ 玄晶 2 · 挂件 1 · 秘籍 1       │ 本周翻牌 3 次 · 最高 85 层 · 可交易装备 2  │
├──────────────────────────────────────────────────────────────────────────┤
│ 记录明细（span 12）                                                       │
│ 2026-12-14  25人英雄洛阳之战   收入 6,000  支出 1,500  [玄晶] [已确认]    │
│ 2026-12-12  百战异闻录         收入 2,000               [已确认]          │
│ 2026-12-10  10人普通夜守孤城   待确认                      [待确认]        │
│                                              [加载更多]                  │
└──────────────────────────────────────────────────────────────────────────┘
```

窄屏（`< md`）：栅格退化为单列，顺序不变；头部第二行信息折行；周期切换器移到头部下方单独一行。

### 2.1 头部信息区

```
<div className="flex items-start justify-between gap-4 flex-shrink-0">
  <div className="flex items-center gap-4">
<button onClick={onBack} aria-label="返回概览" className="p-2 hover:bg-base rounded-tag transition-colors">
      <ArrowLeft className="w-5 h-5 text-muted" />
    </button>
    <div>
      <h2 className="text-2xl font-bold text-main">
        {cleanRoleName(role.name)}
        <span className="text-base font-normal text-muted ml-1.5">· {getBaseServerName(role.server)}</span>
      </h2>
      <div className="flex items-center gap-2 mt-1.5 flex-wrap">
        {/* 心法：图标 + 文本，图标承担识别功能，不计装饰 */}
        {role.martial && (
          <span className="inline-flex items-center gap-1.5 text-sm text-main">
            <SectIcon sectName={role.martial} variant="image" size="xs" />
            {role.martial}
          </span>
        )}
        <span className="text-sm font-mono text-muted" title="装备分数">装分 {formatEquipmentScore(role.equipmentScore)}</span>
        {role.level != null && <span className="text-sm text-muted">Lv.{role.level}</span>}
        {account.type === AccountType.CLIENT && <Tag tone="neutral">代清</Tag>}
        {role.disabled && <Tag tone="neutral">已禁用</Tag>}
        <span className="text-sm text-muted">所属账号：{account.accountName}</span>
      </div>
    </div>
  </div>
  <PeriodToggle />   {/* 复用 IncomeDetail.tsx:320-349 的三段式 */}
</div>
```

- 头部不放大号头像 / 装饰图标；门派图标是信息（心法识别），符合 §5.6「图标服务于信息传达」。
- 账号为 `CLIENT` 时标「代清」：这解释了为什么「败家子」只统计本人账号（`Dashboard.tsx:248-252`），用户在详情页看到代清角色的支出时应能理解口径。
- 「装分」取值顺序：装备区块读取成功后用茗伊权威装分 `detail.scores[detail.wornSuit - 1]`（与 `RoleEquipmentModal.tsx:605` 同口径），否则回落到 `role.equipmentScore`。两者不一致时以茗伊数据为准，因为 `role.equipmentScore` 是账号扫描时的旧快照。

---

### 2.2 装备区块布局（P0，全宽，仿游戏内「配装方案详情」的两栏）

用户提供的《剑网3》「配装方案详情」面板截图是本区块的布局参照（**取代**早先讨论的三栏角色面板方案）：左栏约 1/3 为「心法 + 装分 + 属性加成」摘要，右栏约 2/3 为纵向装备行列表。用户的硬性要求：**强化等级、五行石、大附魔、小附魔、特效装备的特殊标记等信息都要完整展示**（见下方「完整展示规则」）。游戏面板中**没有数据来源**的元素（角色最终属性的百分比、气血 / 攻击力等）不做臆造，也不做任何等级 → 百分比的换算，逐一对照见 §2.3。

卡片内部为「顶栏 + 两栏」，`lg` 及以上两栏宽度比约 1 : 2，`< lg` 单列（退化规则见本节末）：

```
<section className="bg-surface rounded-card border border-base p-4">
  <header className="flex flex-wrap items-center justify-between gap-2">
    <div className="flex items-center gap-3">
      <h3 className="text-sm font-bold text-main">配装方案</h3>
      <div role="group" aria-label="切换套装" className="flex flex-wrap gap-1.5">
        {/* 套装 1 2 3 4 数字切换，写法见下 */}
      </div>
    </div>
    <div className="flex items-center gap-2 text-xs text-muted">
      <span>数据来自茗伊装备库，为游戏内上次登录时的快照</span>
<button aria-label="重新读取装备" className="rounded-tag p-1.5 hover:bg-base transition-colors"><RefreshCw className="w-3.5 h-3.5" /></button>
    </div>
  </header>
  <div className="mt-3 grid gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,2fr)] items-start">
    <RoleEquipmentSummary … />   {/* 左栏：心法 / 装备分数 / 属性加成 */}
    <RoleEquipmentList … />      {/* 右栏：纵向装备行列表，每行完整信息，可展开套装等详情 */}
  </div>
</section>
```

两栏栅格同样必须带 `items-start`：左摘要卡内容通常短于右侧装备列表，缺省会把它拉到与列表等高，卡片底部留出大片空白（与 §3.1「并排区块栅格」同一条规则）。

**完整展示规则（适用于整个装备区块）**：

- 装备区块内**禁止** `truncate`、`line-clamp-*`、`text-ellipsis` 以及手写省略号；所有名称、属性、附魔、说明文字一律完整换行显示（`break-words`，长英文 / 数字串用 `break-all` 仅限数值列以外的自由文本）。
- 列表类信息（属性、五行石孔、五彩石效果、套装效果、获取途径）**逐条**渲染，不用「×N」「等 N 条」汇总代替；只有分组折叠（左栏每组超过 8 条时提供「展开全部」，展开后同样逐条完整显示）。
- 某项信息不存在时按字段性质区分处理：装备**结构上应当具备**的基础字段（套装、推荐心法、外观名称、耐久度、需要等级、获取途径）在展开区保留标签并写明「无」，让用户能分辨「没有」和「没显示」；**只有部分装备才有**的可选字段（五彩石、大附魔、特效效果、使用间隔、特殊说明，以及取不到内容的小附魔）整行不渲染，不写「无」占位（对应反馈 ⑤ ⑦ ⑧）。折叠态第四列对没有的附魔不渲染该行。

**顶栏**：标题写「配装方案」；套装切换为数字按钮 1 2 3 4（`h-7 min-w-7 px-2 rounded-tag border text-xs font-mono`），激活 `border-ds-success-soft bg-ds-success-soft text-ds-success-strong`，未激活 `border-base bg-surface text-muted hover:bg-base/60`；穿戴中的套装带「穿戴中」小字（`text-ds-xs font-normal`），`title` 显示该套装装分。茗伊库里没有数据的套装**不渲染**（`detail.suits` 只含有记录的套装）。截图右上角的「×」**不做**（本页已有「返回」，见 §0.3）。

**左栏 `RoleEquipmentSummary`**（摘要卡，`bg-base/30 rounded-card border border-base p-4`）：

```
┌ [心法图标] 惊羽诀 ────────────┐   text-sm font-bold text-main（SectIcon + detail.forceName）
│ 等级 130 · 已装备 12 / 13      │   text-xs text-muted（detail.level · 有装备部位数）
│ 装备分数                       │   text-xs text-muted
│  23,603                        │   text-2xl font-bold font-mono text-main
│ 基础属性加成                   │   text-xs font-medium text-muted（color === 'white'）
│  体质            579 (+43)     │   左名称 text-xs text-ds-fg，右数值 font-mono tabular-nums
│  力道            326 (+12)     │
│ 战斗属性加成                   │   text-xs font-medium text-muted（color === 'green'）
│  外功会心等级     381 (+52)     │
│  外功攻击       1,204          │
│  …（每组最多 8 条，「展开全部」）│
└───────────────────────────────┘
```

- 心法行：`SectIcon` + `detail.forceName`（为空时整行不显示）。截图中的门派大字「唐门」**不做**：`components/`、`services/`、`contexts/` 中没有心法 → 门派的名称映射，前端也不自行推断。
- 装分：`suit.authoritativeScore > 0 ? authoritativeScore : computedScore`（与 `RoleEquipmentModal.tsx:670` 同口径），随套装切换变化。截图的黄色大号数字改为 `text-main`：黄色属于 `ds-warning` 系，按 AGENTS.md §5.4 仅用于支出 / 警示 / 已用状态。
- 「已装备 12 / 13」：`suit.items.length` / 可用部位数（藏剑为 13，其余心法 12），仅作数量提示。
- 属性分组：数据为 `suit.attributes`（Rust `merge_attributes` 已按同名累加并按总值降序，`equipment_library.rs:674-687`），按 `color` 字段分两组——`'white'` 对应茗伊 font 106 的基础属性行，`'green'` 对应 font 105 的战斗属性行（`equipment_library.rs:319-320`）。分组标题固定写「基础属性加成」「战斗属性加成」，**不写**截图里的「基础」「详细属性」：这些是装备提供的等级加成，不是角色面板的最终属性。每组最多 8 条，超出显示「展开全部」按钮。
- 行样式：名称左对齐 `text-xs text-ds-fg`，数值右对齐 `font-mono tabular-nums text-ds-fg`，括号加成 `text-ds-success-strong`；两列对齐用 `grid grid-cols-[minmax(0,1fr)_auto] gap-x-3`，名称过长时换行不截断，**不加条形图**（截图为纯数值列表，保持扁平）。
- 截图中的「会心 22.34% / 破防 44.79% / 无双 89.32%」「气血 / 攻击力 / 内功防御 4.13% …」**全部不做**，理由见 §2.3。

**右栏 `RoleEquipmentList`**（纵向装备行列表）：只列出当前套装**有装备**的部位，顺序沿用 `RoleEquipmentModal.tsx:37-52` 的 `SLOT_ORDER`：帽子 → 上衣 → 腰带 → 护腕 → 下装 → 鞋子 → 项链 → 腰坠 → 戒指 1 → 戒指 2 → 暗器 → 武器 → 轻剑（仅藏剑或该槽有装备）。空槽不占行；列表底部用一行 `text-xs text-muted` 汇总「另有 N 个部位未装备」。列表自身不滚动，随页面滚动。

单个装备行（`RoleEquipmentRow`）——折叠态是一行**四列**的紧凑行（① 图标 / ② 名称与属性 / ③ 部位与五行石 / ④ 附魔），点击整行在下方展开完整详情：

```
┌────────────────────────────────────────────────────────────────────────────┐
│ [图] 羽昭残夜 (6) [特效] [未强化(限时)]   帽子    彩·见切·锐刃·痛击(陆)  ▾  │  ① 图标
│      1280  外功会心、外功攻击              [石]  定尘血玉·伤·衣             │  ② 名称与属性
│                                                  远风·帽·无双               │  ③ 部位与五行石
└────────────────────────────────────────────────────────────────────────────┘  ④ 附魔
```

- 整行为 `<div role="region" aria-labelledby="{行标题 id}">`，`rounded-tag border transition-colors`；默认 `border-transparent hover:bg-base/60`，展开时 `border-ds-success-soft bg-ds-success-soft/40`。内层为 `<div role="button" tabIndex={0} aria-expanded aria-controls aria-label title>`，`grid min-h-16 grid-cols-[auto_minmax(0,1fr)_auto_minmax(0,1fr)_auto] items-center gap-x-3 px-3 py-2`：图标列 + 信息列 1 + 信息列 2 + 信息列 3 + 行尾 `ChevronDown`（`text-muted h-3.5 w-3.5`，展开时 `rotate-180`）。点击整行或 Enter / Space 切换展开；`aria-label` 为「展开{名称}详情」/「收起{名称}详情」。**不使用**弹窗里的红色选中名（`SELECTED_NAME_COLOR`），红色按 AGENTS.md §5.4 仅用于删除 / 错误。
- **行高稳定**：摘要行加 `min-h-16`（64px = 图标 `h-12` + 上下 `py-2`），第三列无已镶嵌孔、第四列只有 1 条附魔时行高也不会比三列都满的行矮。名称、附魔名换行仍会撑高——这是不截断的必然代价，`min-h-16` 只保证「内容少不塌」，不强行固定高度。
- **① 图标列**：`EquipmentIcon size="lg"`（`h-12 w-12 rounded-tag border bg-base/50 shrink-0`），边框 `border-ds-quality-{star}`（§3.5）。图标按 `jx3Id` 经 `getRoleEquipmentIconUrls` 反查，缺失或加载失败降级 `Package`，不显示错误。
- **② 名称与属性列**（两行）：
  - 第一行：装备名 `text-sm font-medium break-words text-ds-quality-{star}`（完整换行，不截断）；其后是括号精炼 `({strength})`（`text-xs font-mono tabular-nums`，同品质色，如「(4)」）——只显示当前强化数值，**不再**显示 `maxStrength`。`notStrengthened === true` 时加「未强化(限时)」标签 `rounded-tag bg-ds-warning-soft px-1.5 text-ds-xs text-ds-warning-strong`；识别为特效装备时加「特效」标签 `rounded-tag bg-ds-success-soft px-1.5 text-ds-xs text-ds-success-strong`。
  - 第二行：`qualityLevel` 用 `formatEquipmentNumber`（`text-xs text-muted font-mono tabular-nums`，`qualityLevel > 0` 时才显示）；后接**绿色属性短词**：取 `item.attributes` 中 `color === 'green'` 的 `name`，去掉尾部「等级」二字后按出现顺序去重，用「、」连接（如「外功会心、外功攻击」，`text-xs text-ds-fg`）。短词只作导览，完整数值在展开区。
- **③ 部位与五行石列**（两行）：第一行部位标签（取 `utils/equipmentSlots.ts` 的部位标签，`text-xs leading-5 text-ds-fg`）；第二行 `item.gemSockets.filter(s => !s.isEmpty)` 逐孔显示 `frameIconUrl(socket.iconFrame)` 的图标 `h-5 w-5`（`aria-hidden`）——**只显示已镶嵌孔的图标**，不显示文字、不显示空孔、不显示颗数；没有已镶嵌孔时该行留空。
- **④ 附魔列**（纵向堆叠三行，顺序固定）：`五彩石`（`item.feaEnchant`）→ `大附魔`（`item.temporaryEnchantItemId`）→ `小附魔`（`item.permanentEnchantItemId`）各一行 `FrameIcon h-4 w-4` + 名称 `break-words`（紫色，与截图里的附魔名颜色一致）。名称通过魔盒批量接口 `getEnchantPrimaryInfos(ids)`（`services/jx3BoxApi.ts`，`/enchant/primary?id=…&client=std`）按 ID 查询：`subtype` 3=五彩石、2=大附魔、1=小附魔，`Name` 用作名称。接口失败或未命中时回退为属性短词：五彩石 = `feaEnchantLines` 简化出的短词（「 · 」连接）、大附魔 = `simplifyBigEnchantText(getBigEnchantRawText(item))`、小附魔 = `simplifySmallEnchantText(item.temporaryEnchantText)`。**图标取值顺序**：① `/enchant/primary` 的 `icon`（实测大附魔恒为 `null`、小附魔约 1/3 有值）；② 按名称查 `/item/search?keyword=<Name>` 的 `IconID`（`getItemIconIdsByName`，仅接受 `Name` 完全一致的条目）；③ 五彩石再回退 `stoneIconFrame`。大附魔 / 小附魔查不到图标时**只显示名称、不显示图标**——44 / 41 是装备说明里附魔行前的通用贴图（`FEPanel.UITex`，游戏物品浮层里同样是这两个），不是附魔物品自身的图标，折叠态要显示的是附魔物品图标，因此不再回退到 44 / 41。ID 为 0 的项不渲染。名称完整换行，不截断。
- **展开区**（点击整行后在该行下方出现，`border-t border-base px-3 pb-3 pt-2`）：按顺序显示折叠时被省去的完整数值：
  1. 装备分数行：`装备分数 {totalScore}（基础 {baseScore}，精炼 +{refineBonus}，镶嵌 +{gemBonus}）`；0 加成的括号项省略，`totalScore = baseScore + refineBonus + gemBonus`（`:1024`）。
  2. 「属性」：`item.attributes` **全部并排在同一行内流式排列**（`flex flex-wrap items-baseline gap-x-3`，单项 `whitespace-nowrap`），每项「名称 基础值 (+加成)」，宽度不够时整项换行、不在一个属性中间断开；不换算、不截断。无属性时整行不显示。弹窗内的 `ItemDetailCard` 属性区用同一套并排规则，两处表现一致。
  3. 「五行石」：`gemSockets` 每个孔完整显示（图标 + 效果文本，空孔追加「（空孔）」）；颗数用图标已经一眼可见，**不显示**「茗伊记录的五行石颗数」；无孔时整行不显示。
  4. 「五彩石」：图标 + 名称（能查到名称时）+ 三个属性短词；五彩石只有武器才有，`feaEnchantLines` 为空时整行不显示。
  5. 「小附魔：{小附魔短词}」「大附魔：{大附魔短词}」；小附魔所有装备都有、大附魔只有部分装备才有，取不到时整行不显示，不写「无」占位。
  6. `ItemDetailCard variant="detail"`：套装、推荐心法、外观名称、耐久度、需要等级、获取途径、特效效果（含「无法生效」句 `text-ds-warning-strong`）、使用间隔、小 / 大附魔效果、特殊说明——**后五项只在有内容时渲染**，装备本身没有这类描述时不出现空占位。
- **特效装备的识别**：同前（见下）——`specialText` 以「使用：」行识别，识别到时折叠态加「特效」标签，展开区显示说明原文。
- **点击交互**：整行 `role="button"` + `aria-expanded` / `aria-controls` 切换展开区，同一时间只展开一行，再次点击收起。折叠态四列已展示主要信息，完整数值与套装等详情在展开区。
- 默认展开：无；切换套装时收起所有行。

**窄屏退化与换行规则**：

| 断点 | 栅格 | 说明 |
|---|---|---|
| `lg` 及以上 | `[minmax(0,1fr)_minmax(0,2fr)]` 两栏 | 与截图一致：左摘要、右列表 |
| `< lg` | 单列 | 顺序：摘要卡 → 装备行列表 |

- 任何宽度下长文本都换行，不截断；名称、附魔名、属性短词使用 `break-words`，纯数值不拆分（`whitespace-nowrap` 仅用于数值）。
- 摘要卡在 `< lg` 下默认每组显示 5 条，「展开全部」后完整显示。

### 2.3 与游戏内「配装方案详情」面板的逐项对照（可行性核对）

仓库中**没有**现成的配装功能：`components/`、`services/`、`src-tauri/` 搜索「配装 / 方案」只命中 `RoleEquipmentModal.tsx` 的注释（槽位顺序与品质色「与配装器一致」），没有配装方案组件、服务或后端命令；后端也没有图片生成或相册读写命令。本区块的数据只有 `get_role_equipment`（读取茗伊 `equip_stat.v4.db` 与 `bag_stat.v4.db`）。

先回答「左栏最终属性能否得到」：**不能**。`equipment_library.rs` 对 `equip_stat.v4.db` 只读两张表——`OwnerInfo`（`ownerkey, ownername, servername, ownerforce, ownerlevel, ownerscore, ownersuitindex`，`:887-888`）与 `EquipItems`（`suitindex, boxindex, itemid, strength, tabtype, tabindex, tabsubindex, desc, durability, fea_enchant, permanent_enchant, temporary_enchant, diamond_enchant`，`:971-972`）；没有未暴露的总属性、百分比或心法基础值，`EquipmentItem` / `EquipmentSuit` 的全部字段也都已通过 `get_role_equipment` 返回。角色快照（`role_snapshot.rs` `RoleSnapshot`）同样只有金币 / 侠行值 / 装分 / 快照时间。因此左栏只展示「属性加成」。

| 截图 / 要求元素 | 能否实现 | 数据依据 / 替代方案 |
|---|---|---|
| 顶部居中标题「配装方案详情」 | 能（有差异） | 区块标题写「配装方案」，左对齐；页面不居中大标题，与其它区块一致 |
| 右上角「×」 | 不需要 | 详情页已有「返回」（§0.3），区块内不再放关闭按钮 |
| 心法图标 + 心法名「惊羽诀」 | 能 | `detail.forceId` → `SectIcon`，`detail.forceName`；为空时整行不显示 |
| 门派大字「唐门」 | 不能 | 前端没有心法 → 门派名称映射，不自行推断；门派可由心法图标辨认 |
| 「装备分数 23603」大号数字 | 能 | `suit.authoritativeScore`（缺失时 `computedScore`）；颜色用 `text-main`，不用黄色 |
| 「基础」分组：会心 / 破防 / 无双 百分比 | **不能** | 百分比需由等级按游戏公式换算，公式与角色基础值都不在本地；不估算 |
| 「详细属性」：气血 / 攻击力 / 基础攻击力 / 会心效果 % / 加速 / 内外功防御 % / 御劲 / 化劲 / 力道 | **不能**（力道仅部分） | 角色最终数值 = 心法基础值 + 装备加成 + 心法 / 奇穴加成，本地只有装备加成；**替代**：左栏列出「基础属性加成」「战斗属性加成」（如「力道提高 326 (+12)」），分组名与数值都标明是装备加成 |
| 左栏属性列表「左名称 / 右数值」样式 | 能 | 名称左对齐、数值右对齐，纯文本两列；不加条形图 |
| 装备行 · 方形图标 + 品质色边框 | 能 | `jx3Id` 反查图标（联网，可降级）；`star` → `border-ds-quality-{star}` |
| 装备行 · 名称「羽昭残夜」 | 能 | `item.name`，颜色 `text-ds-quality-{star}`，完整换行 |
| **强化等级**（截图「(6)」） | 能 | 折叠态在装备名后显示括号值 `({strength})`；`notStrengthened` 时加「未强化(限时)」标签。`maxStrength` 仍由 `item.maxStrength` 提供（解析自「装备栏精炼 N / M」，回退 6）但不再显示。已知问题：上限只从装备自身说明解析（`equipment_library.rs:411-413`、`:1073`），旧数据缺该行时上限 8 的装备会显示成 6/6，修正见 §7.2 |
| 装备行 · 第二行「1280 破防、无双」 | 能（有差异） | 折叠态第二行 = `qualityLevel` + 绿色属性短词（`color === 'green'` 的 name 去「等级」、去重）；本地没有「关注属性」设定，完整属性值在展开区**全部**列出 |
| **五行石**（截图「熔嵌孔：…提高26」） | 能（逐孔展示） | 折叠态只显示已镶嵌孔（`isEmpty === false`）的 `iconFrame` 图标，不显示文字；展开区逐孔显示 图标 + `text` 原文 + 空孔「（空孔）」，不显示等级。`diamondCount` 仅为颗数，只作文字补充 |
| **五彩石**（名称「彩·见切·锐刃·痛击(陆)」+ 三个属性） | 能（名称需联网） | 折叠态显示 `item.stoneIconFrame` 图标 + 名称；名称按 `item.feaEnchant` 经 `/enchant/primary` 查（§7.1 补记），失败时回退 `item.feaEnchantLines[]` 简化出的三个属性短词；展开区显示图标 + 名称 + 三个属性短词 |
| **小附魔**（蓝色图标数值行，如「外功攻击提高39」） | 能 | 折叠态显示 `/enchant/primary` 查到的名称（ID 为 `item.permanentEnchantItemId`，字段对应关系见 §7.2）；查不到时回退 `item.temporaryEnchantText` 的简化效果短词。图标优先按名称反查物品图标，查不到不显示图标（旧的 41 贴图已废弃） |
| **大附魔**（橙色图标触发说明行） | 能（需改 Rust 才有独立字段） | ID 为 `item.temporaryEnchantItemId`；折叠态显示 `/enchant/primary` 查到的名称，查不到时回退 `item.specialText` 提取的属性短词（如「全破防」）；Rust 改动后改读独立字段。图标优先按名称反查物品图标，查不到不显示图标（旧的 44 贴图已废弃） |
| **特效装备特殊标记**（「使用：…」+「使用间隔」） | 能（需改 Rust） | 以说明文本中的「使用：」效果行识别，显示「特效」标签 + 展开区原文（§7.2）；Rust 改动前用 `specialText` 做不完整识别 |
| 装备行 · 右侧部位名 | 能 | `utils/equipmentSlots.ts` 部位标签（由 `SLOT_ORDER` 抽出） |
| 套装信息（套装名、件数、已激活档位效果） | 能 | `item.setName`、`item.setCount`、`item.setPieces`、`item.setActive`、`item.setEffects[{tier, text}]`；在展开区展示，`setActive >= tier` 的档位用 `text-ds-success-strong`，未激活用 `text-ds-fg-mute`（沿用 `RoleEquipmentModal.tsx:355-368` 规则） |
| 底部「生成图片」「本地相册」 | **不能** | 没有图片生成或相册读写的后端命令，也不新增；两个按钮**省略**。用户需要分享时可对区块截图 |

结论：**两栏骨架（左摘要 + 右装备行列表）可以照截图做；每行的强化等级、五行石（逐孔图标 + 效果）、五彩石（名称 + 三个属性）、小附魔与大附魔（各一行简化效果）、属性、套装、特效标记都能展示；左栏内容从「角色最终属性」改为「装备属性加成」，底部两个按钮省略。** 需要联网的只有五彩石名称与装备图标；大附魔文本与特效识别依赖 §7.2 列出的 Rust 改动；仍无法补齐的只有角色最终属性（无数据）。

## 3. 视觉规范要点

### 3.1 容器

| 层级 | 写法 | 说明 |
|---|---|---|
| 页面 | `flex flex-col h-full gap-5` | 同 `Dashboard.tsx:308` |
| 卡片 | `bg-surface rounded-card border border-base p-4` | 单色底 + 轻边框；**不加 `shadow-*`**（新组件按 design-tokens §4 清单，阴影仅在 hover 时用 `shadow-ds-flat`） |
| 卡片标题 | `text-sm font-bold text-main` + 右侧 `text-xs text-muted` 副标题 | 同 `Dashboard.tsx:415` |
| 指标小格 | `rounded-card border border-base bg-base p-3` | 中性指标 |
| 收入小格 | `rounded-card border-ds-success-soft bg-ds-success-soft/60 p-3` | 正向 |
| 支出小格 | `rounded-card border-ds-warning-soft bg-ds-warning-soft/60 p-3` | 支出 |
| 标签（Tag） | `rounded-tag px-2 py-0.5 text-xs` | 见 3.3 色彩映射 |
| 并排区块栅格 | `grid grid-cols-1 md:grid-cols-12 gap-5 items-start` | **必须带 `items-start`**：否则同一行内较矮的卡片（如「收支概览」）会被拉高到与相邻图表等高，卡片底部留出大片空白 |

### 3.2 间距与字号

| 用途 | class | 值 |
|---|---|---|
| 区块间距 | `gap-5` | 20px（与概览一致；token 表为 `ds-5` 24px，沿用现有页面实际值以保持同页节奏） |
| 卡片内边距 | `p-4` | 16px = `ds-4` |
| 指标之间 | `gap-2` | 8px |
| 头部主标题 | `text-2xl font-bold` | 24px |
| 头部元信息 | `text-sm text-muted` | 14px |
| 指标标签 | `text-xs font-medium` | 12px |
| KPI 数字 | `text-2xl font-bold font-mono tabular-nums` | 24px，**金额一律经 `<MoneyBar />`** |
| 明细表 | `text-sm`（主）/ `text-xs text-muted`（辅） | 14 / 12px |
| 圆角 | `rounded-card`（卡片、输入）/ `rounded-tag`（按钮、Tag） | 4px / 2px |
| 过渡 | `transition-colors duration-ds-fast ease-ds-ease` | 120ms |

### 3.3 颜色映射（全部为语义 class，单 class 同时覆盖光暗主题）

| 语义 | 文字 | 图标（Lucide） | 底 / 边 |
|---|---|---|---|
| 总收入 | `text-ds-success`（大字）/ `text-ds-success-strong`（≤14px） | `TrendingUp` + `text-ds-success-strong` | `bg-ds-success-soft/60 border-ds-success-soft` |
| 总支出 | `text-ds-warning` / `text-ds-warning-strong` | `TrendingDown` + `text-ds-warning-strong` | `bg-ds-warning-soft/60 border-ds-warning-soft` |
| 净收入 ≥ 0 | 同总收入 | `Wallet` `text-muted` | 中性底 |
| 净收入 < 0 | 同总支出 | `Wallet` `text-muted` | 中性底 |
| 副本进度：未清 | `text-ds-success-strong` | 实心绿点 | `bg-ds-success-soft border-ds-success-soft` |
| 副本进度：部分清 | `text-ds-info-strong` | 实心雾蓝点 | `bg-ds-info-soft border-ds-info-soft` |
| 副本进度：待确认 | `text-ds-warning-strong` | `Clock` | `bg-ds-warning-soft border-ds-warning-soft` |
| 副本进度：已清 | `text-ds-neutral` | `Check` | `bg-base border-ds-neutral-soft` |
| 不适用（角色未参与该副本） | `text-muted` | 无 | 无边框 |
| 稀有掉落 Tag | `text-ds-warning-strong` | 无 | `bg-ds-warning-soft border-ds-warning-soft` |
| 可交易装备 Tag | `text-ds-success-strong` | 无 | `bg-ds-success-soft border-ds-success-soft` |
| 代清 / 已禁用 | `text-ds-neutral` | 无 | `bg-ds-neutral-soft` |
| 待确认记录 Tag | `text-ds-warning-strong` | `Clock` w-3 | `bg-ds-warning-soft` |
| 已拒绝记录 Tag | `text-ds-neutral` | 无 | `bg-ds-neutral-soft` |
| 删除 / 错误 | `text-red-600` | `Trash2` | —（仅出现在失败提示与删除操作） |
| 装备名 / 装备品质星 | `text-ds-quality-1` … `text-ds-quality-5`（见 §3.5） | `Star`（仅表示品质星级，颜色跟随品质色） | — |
| 装备图标边框（行内） | — | — | `border-ds-quality-{star}`（§3.5） |
| 装备行默认 / 悬停 / 展开态 | — | — | 默认 `border-transparent`，悬停 `bg-base/60`，展开 `border-ds-success-soft bg-ds-success-soft/40` |
| 行内标签「未强化(限时)」 | `text-ds-warning-strong` | `bg-ds-warning-soft` | `rounded-tag px-1.5 text-ds-xs`；使用限制提示，用警示色 |
| 行内标签「特效」 | `text-ds-success-strong` | `bg-ds-success-soft` | `rounded-tag px-1.5 text-ds-xs`；装备的正面特性，用 `ds-success` 系（AGENTS.md §5.4） |
| 特效说明中的限制句（含「无法生效」） | `text-ds-warning-strong` | — | 仅该句用警示色，其余说明 `text-xs text-ds-fg` |
| 五行石孔图标与效果文本 | 效果 `text-xs text-ds-fg` | 图标地址取自 `iconFrame` | 紧跟图标显示；图标加载失败只留文本 |
| 五行石空孔 | `text-ds-fg-mute` | 无 | 图标 `opacity-50`，文本保留原文「？」并追加「（空孔）」 |
| 属性加成数值行 | 名称 `text-xs text-ds-fg`，数值 `font-mono text-ds-fg`，括号加成 `text-ds-success-strong` | — | 分组标题 `text-muted`；装分大字 `text-main`（不用黄色） |
| 附魔名称（五彩石 / 大附魔 / 小附魔） | 名称 `text-xs text-ds-quality-4`（紫色，同截图附魔名） | 小图标 `h-4 w-4` | 折叠态第四列纵向堆叠，顺序 五彩石 → 大附魔 → 小附魔 |
| 五彩石 / 附魔短词回退 | 属性短词 `text-xs text-ds-fg-mute` | — | `feaEnchantLines` 为空时 `text-muted` |
| 装备部位选中 | 装备名保持品质色 | — | `border-ds-success-soft bg-ds-success-soft/40` |
| 套装已穿戴部件 / 已激活档位 | `text-ds-success-strong` | 无 | — |
| 装备红字说明（`specialText`） | 详情页用 `text-ds-warning-strong` | — | 弹窗现有 `text-ds-danger`（`RoleEquipmentModal.tsx:373`）保留不动；详情页按 AGENTS.md §5.4 把红色留给删除 / 错误，改用警示色 |

> 副本进度四态配色直接复用 `utils/cardStatusStyles.ts` 的 `getCardClass()`，不要在新组件里手写状态色字符串。

### 3.4 图标使用清单（仅信息性）

`ArrowLeft`（返回）、`TrendingUp` / `TrendingDown`（收支）、`SectIcon`（心法）、`Clock`（待确认）、`Check`（已清）、`Wallet`（净收入）、`ChevronDown`（加载更多）、`Package`（装备图标缺失时的占位）、`RefreshCw`（重新读取装备）、`Star`（仅用于装备品质星级，表示信息而非装饰）。不使用：装饰性 `Zap` / `Sparkles`；不用 emoji。

### 3.5 装备品质色（需要在 design-tokens.md 中规范新增）

现状：`RoleEquipmentModal.tsx:63-78` 把五个品质色以**内联 style 硬编码 hex** 写在组件里，并注明「只在装备展示区使用」。新区块若再复制一份，就会出现两处硬编码；若改用 `ds-success` / `ds-warning` 替代，又会把「品质」与「收支语义」混淆（橙色 5 品 ≠ 支出警示）。因此建议把它收编为一个**限定用途的 token 组**，而不是继续散落：

1. 在 `specs/design-tokens.md` 新增小节「§1.6 装备品质色（游戏定义，仅限装备名 / 品质星）」，声明这 5 个颜色来自《剑网3》品质体系，**不是**新的业务语义色，禁止用于按钮、Tag、状态、链接。
2. 在 `index.css` 的亮 / 暗主题块各新增 5 个变量（暗色主题需单独取值以保证在 `bg-surface` 上对比度 ≥ 4.5:1，不能直接复用亮色值）：

   | token | 品质 | 亮色参考值（取自现有弹窗） |
   |---|---|---|
   | `--equip-quality-1` | 白（普通） | `#c8c8c8` |
   | `--equip-quality-2` | 绿（精巧） | `#2f9e44` |
   | `--equip-quality-3` | 蓝（珍奇） | `#1971c2` |
   | `--equip-quality-4` | 紫（稀有） | `#ae3ec9` |
   | `--equip-quality-5` | 橙（史诗 / 传世） | `#f08c00` |

3. 在 `tailwind.config.js` 的 `theme.extend.colors.ds.quality` 下按 `1…5` 映射 `var(--equip-quality-N)`，得到 `text-ds-quality-5` 一类工具类（只开放 `text` 与 `border` 用途即可）。
4. `qualityColor(star, qualityLevel)` 的回退规则（`star` 缺失时按 `qualityLevel` 1500 / 1200 / 600 分档）保持不变，但要从 `RoleEquipmentModal.tsx` 抽到 `utils/equipmentQuality.ts`，弹窗与新区块共用；返回 class 名而不是 hex。
5. 若本轮不愿改动 token 文件，退而求其次的做法是：**抽公共函数共用，仍返回 hex**，并在合规扫描中把该文件登记为已知例外；不要在新组件里再写第二份 hex 常量。

---

## 4. 关键交互

### 4.1 进入 / 返回

- 进入：概览卡片角色名 hover 时 `underline decoration-ds-neutral-soft underline-offset-4`，`title="查看角色详情"`；点击后 `App` 设置 `selectedRoleDetail = { roleId, accountId }`。
- 返回：头部 `ArrowLeft`；`Esc` 键；移动端返回手势由系统处理。
- 页面切换不加动画（与现有三个子页面一致，`duration-ds-slow` 仅用于弹窗）。

### 4.2 空状态

| 场景 | 文案 | 处理 |
|---|---|---|
| 角色在当前账号下找不到（`accounts` 刷新后角色被删） | 「该角色已不在账号列表中」 | 整页空态，仅保留返回按钮；控制台记录 roleId 便于排查，不打扰用户 |
| 当前周期无任何收支记录 | 「{角色名} 在{周期}还没有收支记录」+ 次级说明「切换到「全部」可以查看历史记录」 | 收支概览三项显示 0；趋势图区域显示该文案，不渲染空坐标系 |
| 无团队副本记录 | 「暂无团队副本记录」 | 副本进度区仍渲染当前赛季副本列（状态为「未清」），这是用户最需要的信息 |
| 无试炼记录 | 不渲染试炼摘要区 | P3 区块按需出现，避免一排「0」 |
| 无稀有掉落 | 不渲染稀有掉落区 | 同上 |
| 茗伊装备库中没有该角色的记录 | 「茗伊装备库中没有「{角色名}·{服务器}」的装备记录」+「装备数据由茗伊插件在游戏内登录时写入，登录一次后再来看」 | 仅装备区块显示中性空态（`bg-base/30 border-dashed`），其余区块正常 |
| 从未记录过任何数据 | 「这个角色还没有任何记录，记录第一笔后这里会热闹起来」 | 单一整页空态 + 「前往副本管理」按钮（`onGoRaidManager`，可选） |

### 4.3 加载与失败状态

本页数据全部来自 App 已加载的 `records / accounts / baizhanRecords / trialRecords`，正常情况下**无独立加载过程**。需要处理的是：

- `db.getCurrentSeason()` 失败：`Dashboard.tsx:53-57` 已吞掉错误并置 `null`；详情页同样处理，赛季按钮不显示，周期选择器只保留「本周 / 全部」。
- 若 App 正在刷新记录（`reloadRecords` 期间），头部副标题显示「正在更新记录…」并在「记录明细」标题旁放 `Loader2 w-3 h-3 animate-spin text-muted`；不阻塞已有内容展示。
- 副本进度依赖 `raids` 与 CD 计算：若 `raids` 为空数组，副本进度区显示「尚未配置副本，请先在副本管理中添加」。
- 本页不做任何写操作，因此没有保存失败态；若后续加入「添加记录」入口，复用 `AddRecordModal`，失败提示由现有 `toast.error` 承担。
- 装备是本页**唯一的异步区块**（`get_role_equipment` 读本地 SQLite，通常很快，但仍要处理等待态）；它的加载状态独立于其它区块，读取期间其它区块照常渲染，不做整页 loading。详见 §4.5。

### 4.4 可点击下钻项

| 位置 | 点击后 | 复用的现有能力 |
|---|---|---|
| 收支概览「总收入 / 总支出」小格 | 滚动到「记录明细」并切换类型筛选（全部 / 收入 / 支出） | 页内锚点，无新页面 |
| 来源构成「团队副本」行 | 明细列表筛选为团队副本 | 页内筛选 |
| 来源构成「百战异闻录」行 | 明细筛选为百战 | 页内筛选 |
| 副本进度卡片（已清 / 待确认） | 打开 `RoleRecordsModal`（已有，按 role + raid 展示记录与待确认） | `components/RoleRecordsModal.tsx` |
| 副本进度卡片（未清 / 部分清） | 打开 `AddRecordModal` 预填该角色与副本 | `components/AddRecordModal.tsx` |
| 试炼摘要「查看翻牌统计」 | 打开 `TrialFlipStatsModal`（已有，按角色展示） | `components/TrialFlipStatsModal.tsx` |
| 装备区块 · 套装按钮 | 切换当前展示的套装（第 1–4 套），装分随套装变化 | 页内状态 `activeSuit` |
| 装备区块 · 点击装备行（整行 `role="button"`） | 在该行下方展开完整数值（装备分数、属性、五行石文本、附魔短词）以及套装属性、套装件、推荐心法、外观名称、耐久度、需要等级、获取途径、特殊说明原文 | 整行 `role="button"`（`aria-expanded` / `aria-controls`）切换，复用 `ItemDetailCard variant="detail"`（不再打开弹窗）；折叠态四列为 图标 / 名称(强化)+品质等级+绿色属性短词 / 部位+已镶嵌五行石图标 / 五彩石·大附魔·小附魔名称 |
| 装备区块 · 「重新读取」 | 重新调用 `getRoleEquipment`（游戏内换装并重新登录后使用） | `hooks/useRoleEquipment.ts` 的 `refresh()` |
| 头部「装分」 | 仅展示，不可点击（装备已在页内，无需再下钻） | — |
| 明细行 | 展开显示备注 / BOSS / 掉落物；提供「编辑」「删除」 | `IncomeDetail.tsx` 的行展开模式与 `onEditRecord / onDeleteRecord` |

下钻到弹窗时，弹窗关闭后仍停留在角色详情页，不回到概览。

### 4.5 装备区块的加载、空与失败状态

`get_role_equipment` 的所有「异常」都以 `Err(String)` 返回，前端拿到的 `result.error` 是中文字符串、**没有错误码**（`services/equipmentLibrary.ts:170-185`）。可区分的情形如下（判定依据为 Rust 侧 `equipment_library.rs:945-964` 与 `:1118-1120` 的固定文案）：

| 状态 | 触发条件 | 展示 | 色调 |
|---|---|---|---|
| 未配置游戏目录 | `appConfig.gameDirectory` 为空（前端可直接判断，与 `RoleEquipmentModal.tsx:553-560` 一致） | 「尚未设置游戏目录，设置后可查看装备」；若传入 `onOpenConfig` 则附「前往设置」按钮 | 中性 |
| 读取中 | 首次进入或点击「重新读取」 | 右栏显示 6 行 `border-dashed` 空行占位 + `LoadingSpinner text="正在读取装备数据"`（沿用弹窗写法），左栏显示同一占位 | 中性 |
| 无记录（预期情况） | `error` 以「装备库中没有」开头 | 「茗伊装备库中没有「{角色名}·{服务器}」的装备记录」+ 登录说明 + 「重新读取」 | 中性，`bg-base/30 border-dashed`，**不用警示色**（这不是故障） |
| 茗伊库缺失 / 读取失败 | 其它 `error`（「未找到茗伊装备库…」「读取角色装备失败: …」等） | 原样显示错误文案 + 「请确认游戏目录与茗伊插件数据是否完整」+ 「重新读取」 | 警示，`border-ds-warning-soft bg-ds-warning-soft/40 text-ds-warning-strong`（与弹窗 `:655-660` 一致） |
| 套装为空 | `detail.suits` 中当前套装 `items.length === 0` | 复用 `SuitPanel` 的空套装文案「该套装在装备库中没有装备记录」 | 中性 |
| 图标反查失败 | `getRoleEquipmentIconUrls` 返回空映射或部分缺失 | 对应装备降级为 `Package` 占位，不提示 | — |

说明：

- 「无记录」与「读取失败」靠文案前缀区分是权宜之计；若后续想让 Rust 返回结构化错误码，需要在 `equipment_library.rs` 改返回类型，**不在本方案范围内**。
- 进入详情页即自动读取一次；`gameDirectory / roleName / serverName` 任一变化时重新读取；组件卸载时用 `cancelled` 标志丢弃迟到结果（与弹窗 `:549` / `:584` 一致）。
- 读取失败不弹 toast，错误只留在装备区块内，避免遮挡收支信息。

---

## 5. 组件拆分与文件命名

全部为函数组件、命名导出、PascalCase，放在 `components/role-detail/` 子目录，避免继续扩大 `components/` 平铺。

| 文件 | 职责 | 主要 props |
|---|---|---|
| `components/role-detail/RoleDetail.tsx` | 页面容器：接收 App 数据，按 `roleId` 过滤，计算周期，拼装区块 | `roleId` `accountId` `accounts` `records` `baizhanRecords` `trialRecords` `raids` `equipments` `gameDirectory` `statsPeriod` `onStatsPeriodChange` `onBack` `onEditRecord` `onDeleteRecord` `onAddRecord` `onRefreshRecords` `onOpenConfig?` |
| `components/role-detail/RoleDetailHeader.tsx` | 返回 + 角色身份 + 标签 + 周期切换 | `role` `account` `statsPeriod` `onStatsPeriodChange` `onBack` `refreshing` |
| `components/role-detail/RoleEquipmentPanel.tsx` | 装备区块容器：标题「配装方案」、套装切换、来源副标题、「重新读取」；按状态渲染占位 / 空态 / 失败 / 两栏（摘要 + 列表） | `gameDirectory` `roleName` `serverName` `forceId?` `onOpenConfig?` `onLoaded?(detail)` |
| `components/role-detail/RoleEquipmentSummary.tsx` | 左栏摘要卡：心法 / 等级 / 已装备数、装分大字、「基础属性加成」「战斗属性加成」两组数值列表（每组最多 8 条 + 展开全部） | `detail: RoleEquipmentDetail` `suit: EquipmentSuit` |
| `components/role-detail/RoleEquipmentList.tsx` | 右栏：按 `SLOT_ORDER` 渲染当前套装有装备的行，管理「同一时间只展开一行」状态，底部汇总未装备部位数 | `suit: EquipmentSuit` `iconUrls` `expandedSlot` `onToggleSlot` |
| `components/role-detail/RoleEquipmentRow.tsx` | 单个装备行（§2.2 的四列紧凑行）：折叠态四列 = 图标（品质边框）/ 名称+(强化)+标签+品质等级+绿色属性短词 / 部位+已镶嵌五行石图标 / 五彩石·大附魔·小附魔名称；整行 `role="button"` 展开后显示完整数值与 `ItemDetailCard variant="detail"` | `item: EquipmentItem` `slotLabel` `iconUrl?` `expanded` `onToggle` |
| `components/EquipmentIcon.tsx` | 从 `RoleEquipmentModal.tsx:93-121` 抽出的通用图标（含失败降级），弹窗与详情页共用 | `name` `iconUrl?` `size?` |
| `components/role-detail/RoleIncomeSummary.tsx` | 总收入 / 总支出 / 净收入三格 | `totalIncome` `totalExpense` `totalNet` `onSelectType` |
| `components/role-detail/RoleIncomeTrendChart.tsx` | 按周聚合双柱（Recharts） | `records` `baizhanRecords` |
| `components/role-detail/RoleIncomeSources.tsx` | 来源构成三行 | `sourceBreakdown` `onSelectSource` |
| `components/role-detail/RoleRaidProgress.tsx` | 副本状态网格：记录先按「本副本实例 + 角色 + 当前 CD 窗口」过滤，再判四态（待确认 → 未清 → 部分清 / 已清）；判定与 CD 概览同口径。**不接收统计周期参数**：进度回答「这一轮 CD 还剩什么没打」，切「本周 / 本赛季 / 全部」不改变任何卡片状态 | `roleId` `accountId` `raids` `records` `seasonId?` `onOpenRecords` `onAddRecord` |
| `components/role-detail/RoleRareDrops.tsx` | 稀有掉落 Tag 组 | `records` |
| `components/role-detail/RoleTrialSummary.tsx` | 试炼摘要 | `trialRecords` `equipments` `onOpenFlipStats` |
| `components/role-detail/RoleRecordList.tsx` | 合并明细列表 + 类型筛选 + 展开行 + 加载更多 | `records` `baizhanRecords` `trialRecords` `initialType` `onEditRecord` `onDeleteRecord` |
| `components/role-detail/RoleDetailEmpty.tsx` | 整页空态 | `variant` `roleName` `onGoRaidManager` |
| `hooks/useRoleDetailData.ts` | 纯计算 Hook：过滤、聚合、按周分桶、来源构成、稀有掉落计数；便于单测 | `roleId` `records` `baizhanRecords` `trialRecords` `periodStartTime` |
| `hooks/useRoleEquipment.ts` | 装备异步读取：`status: 'idle' \| 'loading' \| 'success' \| 'empty' \| 'error'`、`detail`、`error`、`iconUrls`、`refresh()`；自动读取、依赖变化重读、卸载丢弃迟到结果 | `gameDirectory` `roleName` `serverName` |
| `utils/roleDetailUtils.ts` | 可单测的纯函数（周期过滤、周分桶、来源聚合），与 Hook 分离 | — |
| `utils/equipmentSlots.ts` | 从 `RoleEquipmentModal.tsx:37-52` 抽出的 `SLOT_ORDER`、`CHANGJIAN_FORCE_ID`、`LIGHT_SWORD_SLOT`、`SUIT_LABELS`，以及弹窗内的 `frameIconUrl`（`:23`，`https://icon.jx3box.com/icon/{frame}.png`），供弹窗与详情页共用，不复制第二份 | — |
| `utils/equipmentQuality.ts` | 从 `RoleEquipmentModal.tsx:63-78` 抽出的 `qualityColor()`（含 `qualityLevel` 回退），返回品质 token class（§3.5） | — |

复用而不新建：`MoneyBar`、`SectIcon`、`FilterSelect`、`RoleRecordsModal`、`AddRecordModal`、`TrialFlipStatsModal`、`LoadingSpinner`、`RoleEquipmentModal` 中**已导出**的 `ItemDetailCard` 与 `AttributeSummary`（弹窗照旧使用；详情页展开区直接复用 `ItemDetailCard`）、`services/equipmentLibrary.ts` 的 `getRoleEquipment` / `getRoleEquipmentIconUrls` 与类型、`utils/cardStatusStyles.ts`、`utils/cooldownManager.ts`、`utils/goldFormat.ts`、`utils/scrapsUtils.ts`。

关于 `RoleEquipmentModal` 的去留：**保留，但不再从详情页打开**。它仍服务账号管理页的角色列表（`AccountManager.tsx:1883-1890`），改它会扩大回归范围；详情页用页内装备行列表 + 行内展开 `ItemDetailCard` 完成同样的「点部位看属性」交互，层级更浅。两者共享 `EquipmentIcon`、`SLOT_ORDER`、`qualityColor` 与 `ItemDetailCard`，避免两份实现。

---

## 6. 实现注意事项

### 6.1 概览侧必须先改的两处

1. `Dashboard.tsx` 的 `luckyRole` / `bigSpender` 聚合结果增加 `roleId` 与 `accountId` 字段（Map value 类型从 `{ roleName; server; totalGold }` 扩为 `{ roleId; accountId; roleName; server; totalGold }`），初始值 `{ roleId: '', accountId: '', … }`。
2. `DashboardProps` 新增 `onShowRoleDetail: (target: { roleId: string; accountId: string }) => void`；`Dashboard.tsx:356` 与 `:388` 的角色名改为 `<button type="button">`。

### 6.2 App 侧接线

- `App.tsx` 新增 `const [selectedRoleDetail, setSelectedRoleDetail] = useState<{ roleId: string; accountId: string } | null>(null)`。
- `App.tsx:1055-1095` 的三元链中，在 `showTrialFlipDetail` 之后、`<Dashboard>` 之前插入 `selectedRoleDetail ? <RoleDetail … /> :` 分支，并把 `onShowRoleDetail={setSelectedRoleDetail}` 传给 `Dashboard`。
- `handleTabChange` 切换到其他 Tab 时清空 `selectedRoleDetail`（与现有三个布尔开关的处理方式一致），避免回到概览时仍停留在详情页。

### 6.3 数据口径

- 记录按 `r.roleId === roleId` 过滤；旧数据可能缺 `roleId`，此时回落到 `r.accountId === accountId && r.roleName === role.name`（与 `Dashboard.tsx:210` 的 `r.roleId || r.accountId` 口径一致）。
- 周期过滤复用 `Dashboard.tsx:59-69` 的 `getPeriodStartTime` 逻辑，建议抽到 `utils/cooldownManager.ts` 或 `utils/roleDetailUtils.ts`，避免第三份拷贝。
- 「败家子」只统计本人账号（`AccountType.OWN`）；详情页的「总支出」**不过滤账号类型**，因为用户已经明确点了某个具体角色，应展示该角色的全部支出。头部「代清」标签负责解释口径。
- 散件：`isScrapsBoss` 记录的 `scrapsValue` 不并入总收入（与 `Dashboard.tsx:175-179` 一致）；若该角色有散件记录，在收支概览下方用 `text-xs text-muted` 副行显示「散件预期净收入 <MoneyBar />」。
- 金额一律经 `<MoneyBar />` 显示（砖 / 金格式化），数字列加 `font-mono tabular-nums`。

### 6.4 现有但本方案未使用、需要时再接入的能力

| 需求 | 现状 | 接入方式 |
|---|---|---|
| 角色在线 / 活跃状态 | `types.ts` 有 `RoleActiveState` / `BatchActiveResult`；App 层未持有按角色的状态 | 需新增 App 级轮询与状态，**本方案不实现** |
| 侠行值 | `RaidCdOverview` 内部通过 `roleSnapshots` 拉取 | 需把快照提升到 App 状态，**本方案不实现** |
| 按角色查询记录的后端命令 | 不存在 `db_get_records_by_role`；前端全量拿 `records` 后自行过滤 | 不新增命令；若记录量过大再评估 |
| 装备快照时间 | `RoleEquipmentDetail` 无时间戳字段 | 用固定副标题说明来源，不显示「更新于」 |
| 五行石等级 | 没有等级数据；`diamondCount` 仅为颗数且编码未破解；`iconFrame` 只是图标编号 | 不显示等级；逐孔直接用 `iconFrame` 显示图标（§7.3） |
| 附魔名称（五彩石 / 大附魔 / 小附魔） | 魔盒 `/enchant/primary?id=…&client=std`（可多个 id）返回裸数组 `[{ID, Name, subtype, icon, UIID, AttriName}]`，subtype 1=小附魔、2=大附魔、3=五彩石 | 新增 `getEnchantPrimaryInfos(ids)`（`services/jx3BoxApi.ts`）批量查询，按 ID 缓存；失败或未命中回退简化效果短词 |
| 五彩石名称 | `feaEnchantLines` 只有效果文本；仓库已有 `getEnchantStoneInfo`（`services/jx3BoxApi.ts`，魔盒 `/enchant/stone?id=`）可按 `feaEnchant` 取名称 | 现改用 `/enchant/primary` 的 `Name`（§7.1 补记）；`getEnchantStoneInfo` 保留但本区块不再依赖 |
| 特效装备 | 无专门字段；含「无法生效」的「使用：」行目前落在 `specialText` | 按「使用：」效果行识别并显示「特效」标签（需改 Rust，§7.2）；改动前用 `specialText` 过渡 |
| 按错误码区分装备读取失败原因 | Rust 以 `Err(String)` 返回中文文案，无错误码 | 前端按文案前缀区分「无记录」与「失败」（§4.5） |

### 6.5 装备区块实现要点

1. **数据来源与调用方式**：`getRoleEquipment(gameDirectory, role.name, role.server)`，对应已存在的命令 `get_role_equipment`（`equipment_library.rs:1113`，内部先 `resolve_game_runtime_directory` 归一化目录，再读 `equip_stat.v4.db`）。按角色名 + 服务器匹配时 Rust 侧会做 `·` / `@` 前缀归一化与服务器短名比较（`:938-964`），因此**直接传 `role.name` 与 `role.server` 即可**，不必先 `cleanRoleName`；与 `AccountManager.tsx:1883-1890` 传参方式保持一致。
2. **`gameDirectory` 来源**：`useAppConfig().appConfig?.gameDirectory`（`contexts/AppConfigContext`），由 `RoleDetail` 取出后传入 `useRoleEquipment`，不要让 Hook 自己读 Context，便于单测。
3. **不新增 IPC**：读取装备、反查图标都走现有封装；`services/db.ts` 里的 `getEquipments` / `saveEquipments` 是试炼之地抽装备用的另一套数据，**与本区块无关**，不要误用。
4. **联网部分可选失败**：`getRoleEquipmentIconUrls` 请求 `node.jx3box.com`，离线时返回空映射。它在 `detail` 之后单独 `await`，结果到达前列表先用 `Package` 占位，不要等图标回来再渲染列表。
5. **与其它区块解耦**：`useRoleEquipment` 的 loading / error 不进入 `useRoleDetailData`；后者保持纯同步计算。`RoleDetail` 通过 `onLoaded(detail)` 把 `scores[wornSuit - 1]` 交给头部显示。
6. **品质色**：按 §3.5 落地；在此之前，新组件不得再复制 `QUALITY_COLORS` / `SELECTED_NAME_COLOR` 常量。
7. **响应式**：按 §2.2 的断点表退化（`lg` 及以上两栏 1 : 2 / `< lg` 单列：摘要在上、列表在下）；摘要卡在窄屏下默认每组只显示 5 条，避免把收支信息推到首屏之外。
8. **可访问性**：套装按钮 `role="group" aria-label="切换套装"` + `aria-pressed`；整行 `role="button"` 带 `aria-expanded` + `aria-controls`；装备行用 `role="region" aria-labelledby` 指向名称；五行石孔图标与五彩石图标 `aria-hidden`（文字已表达含义）；品质色只作颜色，品质星级信息由「品质等级 N」文字承载；标签「未强化(限时)」「特效」为文字标签，不只靠颜色区分。
9. **不做数值换算**：摘要卡与装备行只显示 `attributes` 中的等级值（`base + bonus`），不出现任何百分比；分组只依据 `color` 字段（`'white'` / `'green'`），不自行按属性名归类。
10. **不截断**：`components/role-detail/` 下与装备相关的组件不得出现 `truncate`、`line-clamp-*`、`text-ellipsis`；数值列可用 `whitespace-nowrap`，自由文本一律换行。实现后用一件长名称、多条五行石孔的装备（可用 `RoleEquipmentModal.test.tsx` 的测试数据）检查无省略号。
11. **与 `ItemDetailCard` 的分工**：折叠态四列与展开区的完整数值由 `RoleEquipmentRow` 自行渲染；展开区用 `ItemDetailCard variant="detail"` 只渲染「套装、推荐心法、外观名称、耐久度、需要等级、获取途径、特殊说明」等详情，不重复折叠态已经显示的属性 / 五行石 / 附魔短词。弹窗里的 `ItemDetailCard` 展示不得改变。
12. **特效说明的颜色**：特效说明原文用 `text-xs text-ds-fg`，只有含「无法生效」的限制句用 `text-ds-warning-strong`；`specialText` 中属于大附魔的文本按附魔样式显示，不用警示色。弹窗里 `ItemDetailCard` 的颜色不在本次改动范围内。

### 6.6 合规检查清单（交付前）

- [ ] 所有 UI 文案为简体中文，无 emoji、无连续感叹号
- [ ] 装备区块没有 `truncate` / `line-clamp` / 省略号；折叠态四列紧凑行 = 图标 / 名称+(强化)+品质等级+绿色属性短词 / 部位+已镶嵌五行石图标 / 五彩石·大附魔·小附魔名称；点击整行展开完整数值与 `ItemDetailCard`；缺失时分别写「无」
- [ ] 圆角仅 `rounded-card` / `rounded-tag`
- [ ] 无 `shadow-md / lg / xl`，无 `bg-gradient-to-*`
- [ ] 小字号语义色使用 `*-strong`
- [ ] 收入 `TrendingUp` / 支出 `TrendingDown`，不用其他箭头
- [ ] 列表渲染前做 `Array.isArray` 保护；空状态与失败状态均有中文提示
- [ ] 装备名颜色使用 `text-ds-quality-*`（或经登记的公共函数），组件内无新增 hex 常量；选中态不再使用红色
- [ ] 装备区块覆盖：未配置目录 / 读取中 / 无记录 / 读取失败 / 图标缺失 五种状态，且失败不阻塞其它区块
- [ ] `npm run lint` 不新增 `error`；`node scripts/design-compliance-scan.mjs` 无 high 违规
- [ ] README「更新日志」与 `release-notes/` 按用户视角补一条：「概览页点击角色名可查看该角色的收支、副本进度与记录明细」

## 7. 五彩石名称、特效装备、五行石图标的来源核对（2026-12-18）

本节记录对用户三项追问的只读核对结果，依据为本机茗伊库、魔盒接口实测与仓库现有代码，未改动业务代码。核对环境：应用配置的游戏目录为 `E:\Game\SeasunGame`，茗伊库位于 `E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\interface\my#data\!all-users@zhcn_hd\userdata\role_statistics\`（`equip_stat.v4.db`、`bag_stat.v4.db`）。对照样本为角色「少年白了发」（梦江南）当前穿戴的 12 件装备。

### 7.1 五彩石名称与三个属性的对应

**结论（2026-12-18 初查）：五彩石名称可以按 `feaEnchant` 向魔盒查到；名称中的三个词与三个属性按顺序对应，但少数词不唯一，所以属性一律取自本地效果文本 `feaEnchantLines`，不用名称推算。**

**2026-12-19 补记：后续实测魔盒 `https://node.jx3box.com/enchant/primary?id=<ID>&client=std` 可按 ID 返回附魔主表（裸数组：`ID`、`Name`、`subtype`、`icon`、`UIID`、`AttriName`），`subtype` 1=小附魔、2=大附魔、3=五彩石（`id` 可传多个、用 `&id=` 重复）。因此折叠态第四列改为显示 五彩石 / 大附魔 / 小附魔 的 `Name`；接口失败或未命中仍回退到效果短词。下方旧结论中「大附魔、小附魔没有名称可查」作废。**

**2026-12-20 补记（图标）：`icon` 字段实测在附魔主表里不可靠——大附魔 29/29 全为 `null`，小附魔 69 条里仅 19 条有值。旧实现回退的 44 / 41 是茗伊界面贴图（`FEPanel.UITex`）而非附魔图标，即用户反馈「大附魔图标不正确」的根因。现改为按 `Name` 查 `https://node.jx3box.com/item/search?keyword=<Name>&client=std` 的 `IconID`（只认 `Name` 完全一致的条目）：本机数据实测大附魔 29/29 命中、小附魔 66/69 命中（未命中的是「昆仑玄石·戒指（内伤/外伤）」这类戒指附魔）。查不到时**不显示图标**，只留名称。五彩石仍优先用本地 `stoneIconFrame`。**

- **数据对应**：武器「拨风弩」`feaEnchant = 843`，本地 `feaEnchantLines` 为「外功会心等级提高52 / 外功攻击提高104 / 外功会心效果等级提高208」，与用户截图中该装备的三行属性一致；魔盒 `https://node.jx3box.com/enchant/stone?id=843&client=std` 返回名称「彩·见切·锐刃·痛击(陆)」、`stone_level: 6`、三条属性「外功会心等级提高52，外功攻击提高104，外功会心效果等级提高208」，逐字一致。
- **名称语法**：`彩·词1·词2·词3(阶数)`，阶数为中文数字，等于 `stone_level`（肆 = 4、伍 = 5、陆 = 6）。括号里的「陆」表示六级五彩石。
- **词 → 属性**（取自魔盒接口每条五彩石的 `AttriName` / `Attribute1ID`–`Attribute3ID`，本机 13 个 `feaEnchant` ID 全部可查；列表接口共 1,464 条六级五彩石）：63 个不同的词里 56 个只对应一种属性，如 见切 = 外功会心、锐刃 = 外功攻击、痛击 = 外功会心效果、真刚 = 力道、瞬影 = 身法、斩铁 = 外功破防、无双 = 无双、大化 = 化劲、大御 = 御劲。**7 个词不唯一**：霸体、固本、强击、守护、济世、击破、灵根，在不同五彩石里对应不同属性。因此不能只凭名称反推属性。
- **本机已解析的名称**：525 彩·真刚·锐刃·痛击(陆)、843 彩·见切·锐刃·痛击(陆)、2277 彩·星见·灭气·激流(陆)、537 彩·真刚·斩铁·锐刃(陆)、859 彩·见切·斩铁·痛击(肆)、861 彩·见切·斩铁·痛击(陆)、2180 彩·化雪·杯雪·霜冷(伍)、2510 彩·无双·混沌·霹雳(伍)、3650 彩·灵根·杯雪·海纳(伍)、4898 彩·见切·腐心·痛击(陆)、5674 彩·霸体·大御·耐受(肆)、14739 彩·急速·无双·鹤顶(陆)。
- **查询方式**：仓库已有 `getEnchantStoneInfo(id)`（`services/jx3BoxApi.ts:463-498`，请求 `/enchant/stone?id=<feaEnchant>&client=std`），直接复用，不新增接口。列表接口每页固定 20 条且只返回六级，低阶五彩石必须按 ID 查，所以不用「拉全表再匹配」的做法。
- **离线与失败降级**：本地茗伊物品说明中没有五彩石名称行，离线拿不到名称；此时只显示 `feaEnchantLines` 简化出的三个属性短词，不显示占位名称，不弹错误提示。同一批装备的 ID 合并为一次请求并缓存在会话内。`src-tauri/tauri.conf.json:69` 的内容安全策略已允许连接 `https://node.jx3box.com`，无需新增配置。
- **大附魔、小附魔名称（2026-12-18 旧结论，已作废）**：后经 `/enchant/primary` 实测可按 ID 查到 `Name` 与 `subtype`（1=小附魔、2=大附魔、3=五彩石），详见本节补记与 §2.2 ④。原先用 `item_merged/id/5_<ID>` 查不到名称的结论仅对该接口成立。
- **五彩石图标**：沿用 `stoneIconFrame`（本地为 2341，`https://icon.jx3box.com/icon/2341.png` 可访问）。魔盒返回的五彩石 `UIID`（如 30414）在图标库中没有对应图片，不使用。

### 7.2 特效腰坠（特效装备）识别与附魔字段的对应

**结论：特效装备可以识别，依据是说明中的「使用：」效果行；「可精炼到 8」不是特效装备的特征。识别需要修改 Rust 解析，并一并修正精炼上限的解析位置。**

- **对照样本**：角色「少年白了发」（梦江南）当前腰坠为「斫崖转石」（部位 9，物品 51361，品质 5，当前精炼 6）。茗伊物品说明原文含「装备栏精炼 6 / 8」「体质提高90」「使用：大幅提升自身全破防等级，持续15秒。名剑大会中无法生效。」「使用间隔3分钟」，与用户截图逐行一致。魔盒 `https://node.jx3box.com/equip/trinket?id=51361&client=std` 返回 `SkillID: 38578`、`MaxStrengthLevel: 8`。
- **与普通装备的区别**：
  - 说明文本：特效装备多出一行以「使用：」开头的主动效果，并带「使用间隔N分钟」；普通装备没有。本机 20 条含「使用：」的装备说明里，3 条是特效效果行且都带「使用间隔」，17 条是马具的使用提示「使用：右键点击装备该马具」，不是特效。
  - 与大附魔行的区别：大附魔行描述触发条件、不以「使用：」开头，并对应 `temporaryEnchantItemId`；含「使用：」行的说明没有一条同时带大附魔行。
  - 精炼上限：上限 8 的装备有 793 件，其中 753 件没有「使用：」行；上限 6 的装备里也有特效装备。上限只表示装备档位。
  - 魔盒字段：特效装备 `SkillID` 非空（斫崖转石 38578），普通装备为空（静漪戒）。该字段只有魔盒在线可查，本地没有。
  - 品质、部位、套装、物品 ID 段：与普通装备没有稳定差异，不作为识别条件。
- **大小附魔字段的对应关系**（按 12 件穿戴装备逐件对照，ID 与游戏内行的出现 / 缺失 12 件全部一致）：

| 游戏内的行 | 外观 | 附魔 ID 字段 | 文本字段 |
|---|---|---|---|
| 小附魔（如「外功攻击提高39」） | 蓝色图标（`FEPanel.UITex` 41），数值属性行 | `permanentEnchantItemId` | `temporaryEnchantText`（`equipment_library.rs:424-448` 按位置解析） |
| 大附魔（如「释放伤害招式命中目标有20%几率…无法生效。」） | 橙色图标（`FEPanel.UITex` 44），触发类说明 | `temporaryEnchantItemId` | 目前落在 `specialText`，没有独立字段 |

  - 原因：大附魔行含「无法生效」，在 `:436-441` 被当作小附魔区的结束条件跳过，最后由 `:597-607` 收进 `specialText`；`permanentEnchantText` 只在说明出现「耐久度」行之后才会赋值（`:450-481`），这 12 件装备的说明里都没有该行。
  - `equipment_library.rs:424`、`:450` 两处注释里「小附魔 / 大附魔」的叫法与 ID 字段的实际含义相反，实现时以本表为准，不要按字段名望文生义。
  - 上表的 41 / 44 是装备说明里附魔行前的通用贴图编号（游戏物品浮层里同样是这两个），不是附魔物品自身的图标；前端折叠态改用附魔名称反查物品图标后，这两个编号不再作为图标回退值。
- **当前显示错误**：精炼上限只从装备自身说明解析，而该腰坠的自身说明里没有「装备栏精炼」行（只有物品库说明里有），所以应用目前会把「斫崖转石」显示成「精炼 6/6」，实际是 6/8。本机 420 件已穿戴装备中只有 50 件的自身说明带该行。
- **Rust 改动点**（`src-tauri/src/mingyi/equipment_library.rs`）：
  1. `parse_equipment_desc`（`:334`）：遇到以「使用：」开头且不是「右键点击装备」提示的行时写入新增的 `use_effect_text: Option<String>`；「使用间隔N分钟」行写入 `use_interval_text: Option<String>`。
  2. 同一函数中，把橙色图标（触发类、含「无法生效」）的说明行单独保存为大附魔文本（如 `big_enchant_text`），不再与大附魔无关的 `specialText` 混用；小附魔文本的解析位置不变。
  3. `parse_item_info_desc`（`:731`）：对物品库说明做同样的识别，作为装备自身说明缺行时的回退。
  4. `EquipmentItem`（`:90-167`）与中间结构（`:641-644` 附近）增加上述字段，随 `get_role_equipment` 返回；不新增数据库表，前端不读写 localStorage。现有 `permanent_enchant_item_id` / `temporary_enchant_item_id` 字段名保持不变，避免影响已有调用方。
  5. 精炼上限：`max_strength` 目前只取自装备自身说明（`:411-413`、`:1073`）。改为自身说明缺该行时，再从物品库说明的「装备栏精炼 N / M」取上限，仍取不到才回退 6。
  6. 补充单元测试：带「使用：」行的腰坠说明、大附魔行与小附魔行同时存在的腰带、上限只在物品库说明中的装备、带马具使用提示的物品、不带「使用：」行的普通装备各一例。
- **界面标注**：折叠态名称后的括号强化值旁加标签「特效」（`bg-ds-success-soft text-ds-success-strong`），与现有「未强化(限时)」标签同组；展开区显示特效说明原文与使用间隔，「名剑大会中无法生效」这类限制句用 `text-ds-warning-strong`。不新增图标。

### 7.3 五行石图标资源

**结论：茗伊提供的 `gemSockets.iconFrame` 就是游戏在该孔前显示的五行石图标编号，直接拼成魔盒图标地址即可，不需要查表映射，也不需要解析游戏安装目录。**

- 用法：`https://icon.jx3box.com/icon/{iconFrame}.png`。实测本机出现的 7527、7528、7529、7530 均返回 `image/png`。现有 `frameIconUrl` 与弹窗已是这种写法，并有图标地址断言（`components/RoleEquipmentModal.test.tsx:398-440`）。
- 取值：茗伊未提供图标时后端把 `icon_frame` 回退为 7529（`equipment_library.rs:542`），前端把图标仅作为图标显示，不据此显示等级。
- 游戏目录：五行石物品为「五行石（一级）」至「五行石（八级）」，图标图片打包在游戏资源包内，安装目录没有可直接读取的图标文件，所以不采用读取游戏目录的方案。
- `diamond_enchant` 的元素值是镶嵌效果的内部编码，编码表没有公开来源，不用于推算等级或名称。
- **降级**：图标加载失败时隐藏图片，保留效果文本；离线时文字仍完整可读。
- **实现改动点**：前端 `RoleEquipmentRow` 逐孔显示图标与效果文本；Rust 侧不需要为五行石新增字段。
