# 茗伊与官方战斗数据格式解析

> 状态：📖 参考资料（非功能设计）
> 依据：魔盒 4 篇官方/作者文档 + 本机真实游戏目录逐文件实测
> 最后整理：2026-12-05 · 对应仓库 v2.2.x

本文只描述**数据长什么样、怎么解、有哪些坑**。击杀判定算法见 [`jcl-encounter-recognition-design.md`](./jcl-encounter-recognition-design.md)，本文不重复。

> ⚠️ 文中所有真实角色名、服务器、账号 UID、玩家 dwID 已替换为占位符（`<角色名>`、`<区服>`、`<UID>`、`<dwID>`），敏感信息不外泄。

---

## 1. 数据源全景

### 1.1 实测环境

| 项目 | 值 |
|---|---|
| 游戏根目录 | `E:\Game\SeasunGame` |
| 运行目录 | `SeasunGame\Game\JX3\bin\zhcn_hd` |
| 实测样本量 | JCL 3357 份 · 官方战斗统计 12900 份（3225 场 × 4 类）· chatlog 单角色 20289 行 |
| 编码 | 全部中文均为 **GBK / GB18030**（非 UTF-8，非 UTF-8 with BOM） |

### 1.2 目录地图

```
zhcn_hd\
├── userdata\fight_stat\log_1_{0..3}_{战斗ID}.jx3dat     ← 官方战斗统计（客户端产出）
└── interface\my#data\
    ├── <UID>@zhcn_hd\userdata\
    │   ├── combat_logs\*.jcl                             ← 茗伊战斗日志（JCL，纯文本）
    │   ├── fight_stat\*_*_*.fstt.jx3dat                  ← 茗伊战斗统计（KLua）
    │   ├── chat_log\chatlog_<hash>.v2.db                 ← 茗伊聊天记录（SQLite）
    │   ├── gkp\*.gkp.jx3dat                              ← 茗伊 GKP 记账（二进制/加密）
    │   └── userdata.db                                   ← 角色统计快照（SQLite）
    └── !all-users@zhcn_hd\userdata\role_statistics\
        ├── equip_stat.v4.db / bag_stat.v4.db             ← 装备/背包库（SQLite）
        ├── dungeon_stat.v3.db                            ← 副本进度（SQLite）
        └── role_stat.jx3dat / task_stat.jx3dat           ← 加密，无法解析
```

### 1.3 四种格式对照

| 格式 | 容器 | 文本编码 | 可解析性 | 本项目是否使用 |
|---|---|---|---|---|
| `.jcl` 茗伊战斗日志 | 纯文本，TAB 分隔 6 列 | GBK，CRLF 换行 | ✅ 完全可解析 | ✅ 核心数据源 |
| `*.fstt.jx3dat` 茗伊战斗统计 | `CNDK` KLua | GBK | ✅ 可解析（字段未文档化部分需实测推断） | ⬜ 未使用 |
| `log_1_*.jx3dat` 官方战斗统计 | `CNDK` KLua | GBK | ✅ 可解析 | ⬜ 未使用 |
| `.gkp.jx3dat` GKP 记账 | 二进制/加密 | — | ❌ 内容不可读，仅文件名可用 | 仅文件名 |
| `chatlog_*.v2.db` 聊天记录 | SQLite | UTF-8 | ✅ 完全可解析 | ✅ 收入/掉落/支出 |
| `*.jx3dat`（manifest / role_stat / task_stat 等） | 自定义加密 | — | ❌ 需 UUID 密钥 + 客户端算法 | ❌ |

---

## 2. KLua（CNDK）容器格式

官方统计和茗伊统计共用同一套容器，**这是最容易踩坑的地方**：`.jx3dat` 不是纯文本，但也不是二进制，而是「16 字节头 + 一段 Lua 表字面量」。

### 2.1 头部结构（实测确认）

```
偏移  长度  含义
0     4    魔数 "CNDK"（43 4E 44 4B）
4     4    校验值（随时机变化，实测非内容校验和，可跳过）
8     4    u32 小端 = 正文长度
12    4    u32 小端 = 正文长度（与偏移 8 重复）
16    N    正文：return { ... }，GBK 编码
```

实测两组样本验证：

| 文件 | 文件长度 | 偏移 8/12 的值 | 正文长度 |
|---|---:|---:|---:|
| `log_1_0_11.jx3dat` | 209 | 0xC1 = 193 | 209 − 16 = 193 ✅ |
| `log_1_0_1.jx3dat` | 123591 | 0x1E2B7 = 123575 | 123591 − 16 = 123575 ✅ |
| `*.fstt.jx3dat` | 423291 | 0x6756B = 423275 | 423291 − 16 = 423275 ✅ |

> 结论：**正文 = 字节流 [16..]**，长度可由文件长度反推，不必信任偏移 8 的值（但可用于截断检测）。
> 正文是 Lua return 语句字面量，不是 JSON：`=` 而非 `:`，表键可为 `[数字]=`，字符串用双引号，布尔为 `true/false`。
> 解析时不要 `JSON.parse`，需要自己写轻量 Lua 表扫描器，或按已知结构做定向切片。

### 2.2 编码要点

- 字符串值（角色名、NPC 名、技能名）是 **GBK 字节**，直接按 UTF-8 读会乱码。
- `szName="..."` 中可能含 `·`（分隔角色名与服务器）与 `@`，不含转义引号。
- 数字一律十进制字面量，无科学计数法。

---

## 3. 茗伊战斗日志（JCL）

### 3.1 通用行结构

```
<CRC>\t<游戏逻辑帧>\t<Unix秒>\t<客户端毫秒>\t<事件类型>\t<LuaData>
```

实测样本（已脱敏）：

```
847679702	3155939	1796451012	2212472	4	{<dwID>,"<角色名>·<区服>",10,10243,21424,[8]="<UID>"}
```

| 列 | 含义 | 备注 |
|---|---|---|
| 1 | CRC 校验码 | **官方已废弃**，值随机，不要用于去重 |
| 2 | 游戏逻辑帧 | 同一帧可有多条事件，可作顺序依据 |
| 3 | Unix 时间戳（秒） | 唯一可靠时间基准 |
| 4 | 客户端毫秒数 | 高精度时间，配合第 3 列算先后 |
| 5 | 事件类型枚举 | 见 §3.2 |
| 6 | LuaData | GBK，`{...}` 包裹，字段顺序固定 |

文件本身：无 BOM、**CRLF 换行**、GBK 编码。按 `\n` 切分后务必 `trim_end('\r')`，否则最后一列尾部会带 `\r`，影响数值解析。

### 3.2 LOG_TYPE 枚举（30 类）

| 值 | 名称 | LuaData 结构 |
|---:|---|---|
| 1 | FIGHT_TIME | `{ bFighting, szUUID, nDuring, nMapID }` |
| 2 | PLAYER_ENTER_SCENE | `{ dwID }` |
| 3 | PLAYER_LEAVE_SCENE | `{ dwID }` |
| 4 | PLAYER_INFO | `{ dwID, szName, dwForceID, dwMountKungfuID, nEquipScore, szGUID }` |
| 5 | PLAYER_FIGHT_HINT | `{ dwID, bFight, fCurrentLife, fMaxLife, nCurrentMana, nMaxMana }` |
| 6 | NPC_ENTER_SCENE | `{ dwID }` |
| 7 | NPC_LEAVE_SCENE | `{ dwID }` |
| 8 | NPC_INFO | `{ dwID, szName, dwTemplateID, dwEmployer, nX, nY, nZ, nFace }` |
| 9 | NPC_FIGHT_HINT | `{ dwID, bFight, fCurrentLife, fMaxLife, nCurrentMana, nMaxMana }` |
| 10 | DOODAD_ENTER_SCENE | `{ dwTemplateID }` |
| 11 | DOODAD_LEAVE_SCENE | `{ dwTemplateID }` |
| 12 | DOODAD_INFO | `{ dwID, dwTemplateID, nX, nY, nZ, nFace }` |
| 13 | BUFF_UPDATE | `{ dwPlayerID, bDelete, nIndex, bCanCancel, dwBuffID, nStackNum, nEndFrame, bInit, nLevel, dwSkillSrcID, bIsValid }` |
| 14 | PLAYER_SAY | `{ szText, dwTalkerID, nChannel, szName }` |
| 15 | ON_WARNING_MESSAGE | `{ szWarningType, szText }` |
| 16 | PARTY_ADD_MEMBER | `{ dwTeamID, dwMemberID, nGroupIndex }` |
| 17 | PARTY_SET_MEMBER_ONLINE_FLAG | `{ dwTeamID, dwMemberID, nOnlineFlag }` |
| 18 | MSG_SYS | `{ szText, szChannel }` |
| 19 | SKILL_CAST_LOG | `{ dwCaster, dwSkillID, dwLevel }` |
| 20 | SKILL_CAST_RESPOND_LOG | `{ dwCaster, dwSkillID, dwLevel, nRespond }` |
| 21 | SKILL_EFFECT_LOG | `{ dwCaster, dwTarget, bReact, nType, dwID, dwLevel, bCriticalStrike, nCount, tResultCount }` |
| 22 | SKILL_BLOCK_LOG | `{ dwCaster, dwTarget, nType, dwID, dwLevel, nDamageType }` |
| 23 | SKILL_SHIELD_LOG | `{ dwCaster, dwTarget, nType, dwID, dwLevel }` |
| 24 | SKILL_MISS_LOG | `{ dwCaster, dwTarget, nType, dwID, dwLevel }` |
| 25 | SKILL_HIT_LOG | `{ dwCaster, dwTarget, nType, dwID, dwLevel }` |
| 26 | SKILL_DODGE_LOG | `{ dwCaster, dwTarget, nType, dwID, dwLevel }` |
| 27 | COMMON_HEALTH_LOG | `{ dwCharacterID, nDeltaLife }` |
| 28 | DEATH_NOTIFY | `{ dwCharacterID, dwKiller }` |
| 29 | TARGET_LOCATION | `{ dwType, dwID, nX, nY, nZ }` |

### 3.3 实测事件分布（单份 4.17 MB / 35875 行首领战样本）

| 类型 | 条数 | 占比 | 典型样本（脱敏） |
|---:|---:|---:|---|
| 21 技能效果 | 19146 | 53.4% | `{<dwID>,<dwID>,0,1,100366,1,false,2,{[13]=0,[14]=0}}` |
| 13 BUFF 刷新 | 15200 | 42.4% | `{<dwID>,false,10183,true,3307,1,3156062,false,6,<dwID>,true}` |
| 4 玩家信息 | 745 | 2.1% | 每名玩家 1 条，含心法/装分/GUID |
| 8 NPC 信息 | 209 | 0.6% | `{<dwID>,"李复",139332,0,5906,53472,1280256,9}` |
| 6/7 NPC 进出场景 | 190 | 0.5% | 用于判断实体生命周期 |
| 9 NPC 战斗状态 | 21 | 0.06% | 参战/脱战 + 血量 |
| 28 死亡通知 | 31 | 0.09% | `{<dwID>,0}`，0 = 无击杀者（环境/脚本） |
| 1 战斗时间 | 2 | — | 开场 1 条 + 收尾 1 条 |
| 其他（2/3/5/10/11/12/14/15/19/22/23/26/27） | 少量 | — | |

> **性能结论**：13 + 21 占 95.8%。只做「这场首领是否被打死」时，`1/8/9/28` 足够，遇到其他类型应立即 `continue`，不要先 GBK 解码再判断——解码是这份文件最贵的一步（当前实现即如此）。

### 3.4 与公开文档的实测差异（重要）

| 字段 | 文档写法 | 实测 | 影响 |
|---|---|---|---|
| type 1 FIGHT_TIME | `{ bFighting, szUUID, nDuring }` | **4 个字段**，第 4 位 = MapID（如 `835`） | 可直接从 JCL 取副本 ID，无需依赖文件名 |
| type 8 NPC_INFO | 7 个字段 | **8 个字段**，末位疑为朝向/面向（如 `9`、`162`、`1`） | 多出的字段不要当坐标用 |
| type 12 DOODAD_INFO | 5 个字段 | **6 个字段**，末位疑为朝向 | 同上 |
| type 21 tResultCount | 文档称 `nCount` 为元素个数 | 实测为**稀疏表** `{[13]=0,[14]=0}`，`nCount` 与表内实际键数不一定相等 | 不要按 1..nCount 遍历，要按键遍历 |
| type 28 dwKiller | 击杀者 ID | 大量为 `0` | 不能靠 killer 反查「谁杀的」，只能用死亡目标 ID |

### 3.5 szUUID 的隐藏价值

```
zhcn_hd::<区服>::<战斗起始Unix秒>::15714::<团队实例ID>/25::U<角色UID>/<记录者dwID>
```

| 段 | 含义 | 用途 |
|---|---|---|
| 1 | 客户端标识 `zhcn_hd` | 版本/语言区分 |
| 2 | 服务器名 | 与角色表比对归属 |
| 3 | 战斗开始 Unix 秒 | 与 type 1 时间戳互为校验 |
| 4 | 服务器/场景编号（实测 `15714`） | 用途未知，可忽略 |
| 5 | `团队实例ID/人数` | 提取 10/25 人规模 |
| 6 | `U<角色UID>/<记录者dwID>` | **直接对应 `my#data\<UID>@zhcn_hd` 目录名** |

第 6 段的 `U` 后缀数字就是角色目录名，可用来**反查这份 JCL 属于哪个账号/角色**，避免把代清号的日志记到本人头上。当前实现即用此规则校验 UID 归属（`jcl_uuid_matches_uid`）。

### 3.6 文件名结构

```
YYYY-MM-DD-HH-MM-SS-<副本名>(<MapID>)-<首领名>(<首领模板ID>).jcl
例：2026-12-05-14-10-13-25人普通洛阳之战(835)-煞将(139308).jcl
```

- 时间为**战斗开始**时间（与 type 1 起始戳一致）。
- 副本名含难度/人数前缀（`25人普通`、`10人英雄`、`试炼之地`）。
- 末段 `(139308)` 是 NPC 模板 ID，**不是**运行时 dwID；两者不能混用。
- 文件名是 GBK，读取必须按字节转 GBK 再解析，不要直接 `to_string()`。

---

## 4. 茗伊战斗统计（`*.fstt.jx3dat`）

茗伊插件「战斗统计」导出的单场统计，**与官方统计是两个独立文件**，但容器相同（`CNDK` + 16 字节头）。

### 4.1 命名

```
YYYY-MM-DD-HH-MM-SS_<首领名>_<首领模板ID>.fstt.jx3dat
例：2026-12-05-13-48-25_拜火燎原团士兵_78.fstt.jx3dat
```

与同目录 JCL 一一对应（同时间戳、同首领模板 ID）。

### 4.2 主结构（21 个索引键）

| 键 | 常量名 | 含义 | 实测样本 |
|---:|---|---|---|
| 1 | UUID | 战斗唯一标识 | 同 JCL 的 szUUID 格式 |
| 2 | BOSSNAME | 首领名 | `"拜火燎原团士兵"` |
| 3 | VERSION | 数据版本号 | 常缺失（nil） |
| 4 | TIME_BEGIN | 战斗开始 Unix 秒 | `1796449705` |
| 5 | TICK_BEGIN | 开始毫秒 | 常缺失 |
| 6 | TIME_DURING | 战斗时长（秒） | 常缺失，可从 `[12][1]` 取 |
| 7 | TICK_DURING | 时长毫秒 | 常缺失 |
| 8 | AWAYTIME | 死亡/掉线节点表 | 无人死亡时 `{}` |
| 9 | NAME_LIST | `dwID → "角色名·区服"` | 见下 |
| 10 | FORCE_LIST | `dwID → 门派/势力 ID` | 宠物为 0 |
| 11 | EFFECT_LIST | `"type,skillId,level" → {名称, 是否隐藏, type, skillId, level}` | `"1,13425,34"={"圣手织天",false,1,13425,34}` |
| 12 | DAMAGE | 输出统计 | 见 §4.3 |
| 13 | HEAL | 治疗统计 | 同结构 |
| 14 | BE_HEAL | 承疗统计 | 同结构 |
| 15 | BE_DAMAGE | 承伤统计 | 同结构 |
| 16 | EVERYTHING | 战斗复盘（逐事件） | **实测可能整段缺失** |
| 17 | ABSORB | 化解统计 | `{0,0,[4]={},[3]=0}` |
| 18 | PLAYER_LIST | 玩家信息缓存 | 实测常为 `{}` |
| 19 | SERVER | 所在服务器 | `"<区服>"` |
| 20 | MAP | 所在地图（MapID） | `835` |
| 21 | *(文档未列)* | `dwID → 短名`（去掉 `·区服`） | 实测存在，文档缺失 |

> `[21]` 是本机实测发现的**文档缺项**：值是 `[9]` 去掉 `·区服` 后的短名，用于界面紧凑显示。

### 4.3 统计数据子结构

```
[12] = { TIME_DURING, TOTAL, TOTAL_EFFECT, STAT = {
            [1]=TOTAL, [2]=TOTAL_EFFECT, [3]=DETAIL, [4]=SKILL, [5]=TARGET } }
```

- `DETAIL`：命中次数 / 最大值 / 最小值 / 平均值 / 总量（含有效值），14 个下标。
- `SKILL`：键为 `"type,skillId,level"`，值为该技能的明细，内部再带 `DETAIL` 与 `TARGET`。
- `TARGET`：键为对方 dwID，值为对该目标的统计，内部再带 `DETAIL` 与 `SKILL`。

实测片段（脱敏，`[12]` 输出统计）：

```
[12]={83,1520600,[4]={[<dwID>]={[2]=0,[3]={[0]={[13]=0,[7]=0,[1]=5,[2]=0,[4]=0,[8]=-1,[9]=0,
[5]=0,[10]=0,[14]=0,[3]=0,[6]=-1,[12]=0,[11]=0}},[1]=0,[4]={["1,2487,1"]={[7]=0,[1]=3,...}}}}}
```

- 首元素 `83` = 战斗时长（秒）。
- `[4]` 才是 `STAT`；`STAT[1]`/`[2]` 为总伤害/总有效伤害。
- 技能键里的 `type`：`1` = 技能，`2` = buff/效果（与 JCL 的 s/b 前缀语义对应）。

### 4.4 解析难点

- **键名不是字符串而是下标**，可读性差；必须建立「下标 → 语义」映射表（即上表）。
- 缺失字段直接不出现（Lua nil 语义），不能假设所有 21 个键都存在。
- 值是嵌套 5～6 层的稀疏表，递归解析时要用「键值对扫描 + 栈」而不是正则。
- 数值全部为整数；`-1` 在 `DETAIL[8]` 等位置表示「无有效样本」。

---

## 5. 官方战斗统计（`log_1_*.jx3dat`）

### 5.1 命名与成组规则

```
log_1_<统计类型>_<战斗ID>.jx3dat
```

| 统计类型 | 含义 | 实测键的身份 |
|---:|---|---|
| 0 | 伤害 | 键 = **输出者** dwID |
| 1 | 治疗 | 键 = **治疗者** dwID |
| 2 | 承伤 | 键 = **承伤者** dwID，tSkill 内 `dwObjectID/szObjectName` = 伤害来源 |
| 3 | 承疗 | 键 = **承疗者** dwID，tSkill 内为治疗来源 |

- **同一场战斗固定产出 4 个文件**（0/1/2/3），战斗 ID 相同，必须成组使用。
- 实测本机：12900 个文件 = 3225 个 ID × 4，**每场都齐全**，无缺类型的情况。
- 文件名一旦改动（尤其去掉 ID 段）就无法与同场其他类型配对，魔盒文档特别强调「解析时需保证文件名没有改动」。

### 5.2 正文结构

```
return {
  tDamage = { { dwID, nValuePer, nValue }, ... },   -- 每人一行汇总
  tSkills = { [dwID] = {
      tSkill = { { dwID, dwObjectID, szObjectName, dwCount, dwHit, dwCriticalStrike, ... }, ... },
      tInfo  = { szName, nLevel, bClientPlayer, dwForceID, dwMKungfuID },
      nTotalValue = <该单位总量>
  }, ... }
}
```

实测（伤害类型，脱敏）：

```
tDamage={{dwID=<dwID>,nValuePer=54607,nValue=16982814}, ...}
tSkills={[<dwID>]={tSkill={{dwParry=0,nDamage=144889,dwDodge=0,dwSkillImmunity=0,
  nTotalCSDamage=89226,dwID=36502,dwObjectID=...,nMinDamage=783,nMaxInsightDamage=0,
  nTotalInsightDamage=0,nMinInsightDamage=0,dwCriticalStrike=31,dwHit=72,dwInsight=0,
  dwCount=72,dwReact=0,nType=0,nSrcType=1,nTotalDamage=55663,nMaxDamage=1964,
  nMinCSDamage=1786,dwShield=0,nMaxCSDamage=5388}, ...},
  tInfo={nLevel=50,bClientPlayer=false,dwForceID=7,szName="<角色名>·<区服>",dwMKungfuID=10224},
  nTotalValue=13891704}}
```

### 5.3 字段实测推导（文档未写清的部分）

| 推导 | 依据 |
|---|---|
| `nDamage = nTotalDamage + nTotalCSDamage` | 144889 = 55663 + 89226；762931 = 267772 + 495159（多组一致） |
| `nTotalDamage` = 非会心伤害，`nTotalCSDamage` = 会心伤害 | 上述恒等式 + `dwCriticalStrike` 独立计数 |
| `dwCount` = `dwHit` ≈ 命中/释放次数 | 样本中两者恒等（72/72、37/37、162/162） |
| `dwCriticalStrike` = 会心次数 | 31 次会心 / 72 次命中 |
| `nValuePer = nValue / 战斗时长(秒)` | 16982814 / 54607 ≈ 311 秒，四类文件反推时长一致 |
| `nMaxCSDamage / nMinCSDamage` = 会心最大/最小，`nMaxDamage / nMinDamage` = 整体最大/最小 | 会心区间落在整体区间内 |
| `nSrcType=1` 表示玩家自身来源 | 玩家技能条目恒为 1；宠物/其他来源需单独核验 |
| `nType` 实测绝大多数为 0 | 语义未知，文档作者亦标注「不知道干嘛的」，不要依赖 |
| `dwShield / dwParry / dwDodge / dwInsight / dwSkillImmunity` | 分别对应 吸收 / 格挡 / 闪避 / 识破 / 免疫 次数 |
| `nLevel=50` | 对应苍生铸世 50 级版本，可作版本判断旁证 |
| `bClientPlayer=true` | 标记本机角色 |

> 空战斗也会落盘：实测存在 209 字节的「零伤害」文件，`tSkill={}`、`nTotalValue=0`、`nValue=0`。解析时不能把「文件存在」等同于「打过一场」。

### 5.4 战斗 ID 与时间的关系（实测纠正）

魔盒示例文档称「战斗 ID 越新的记录越小」。实测本机 3225 个 ID 的 mtime 分布：

| ID 区间 | 文件时间 |
|---|---|
| 1 – 11 | 2026-12-05 13:40 – 14:40 |
| 12 – 19 | 2026-12-04 |
| 20 – 199 | 2026-12-01 |
| 200 – 1600 | 2026-11-14（多份集中在同一天） |
| 2000 – 3225 | 2026-06-07 |

结论：**ID 与时间不是全局严格单调**，ID 会在批量重编号/回绕时被复用，同一天内也可能出现「ID 大的反而更早」的段。**判断新旧请用文件 mtime（或正文战斗内容），不要用 ID 大小**。原作者也提到「每场战斗结束都要把 fight_stat 里所有文件尾部 ID+1（游戏卡顿的原因之一）」，这与实测的时间跳变现象吻合。

---

## 6. 茗伊聊天记录（`chatlog_*.v2.db`）

创业内最可靠的**经济数据**来源（掉落、工资、支出都从这里取），JCL 只有战斗过程。

### 6.1 位置与结构

```
interface\my#data\<UID>@zhcn_hd\userdata\chat_log\chatlog_<6位hash>.v2.db
```

一个角色可能有多个分库文件（按时间切分），**必须遍历目录下全部 `*.db` 合并查询**。

```sql
CREATE TABLE ChatLog (
  hash    INTEGER NOT NULL,
  type    VARCHAR(64) NOT NULL,   -- 消息频道/类别
  time    INTEGER NOT NULL,       -- ⚠️ 秒级 Unix 时间戳，非毫秒
  talker  NVARCHAR(20) NOT NULL,
  text    NVARCHAR(400) NOT NULL, -- 纯文本，正则匹配用这个
  msg     NVARCHAR(4000) NOT NULL,-- XML 富文本，取物品 ID / 金额分量用这个
  PRIMARY KEY (time, hash)
);
-- 索引：ChatLog_type_idx / ChatLog_talker_idx / ChatLog_text_idx
```

### 6.2 实测 type 分布（单角色 20289 行）

| type | 条数 | 含义 |
|---|---:|---|
| `MSG_ROOM` | 7623 | 团队房间频道（拍团/底薪/购买都在这里） |
| `MSG_ITEM` | 6771 | 物品进出包 |
| `MSG_TEAM` | 4716 | 团队频道 |
| `MSG_CONTRIBUTE` | 272 | 贡献 |
| `MSG_MONEY` | 270 | 金钱变动 |
| `MSG_WHISPER` | 104 | 密语（购买消息也可能在此） |
| 其他 | — | `MSG_ARCHITECTURE` / `MSG_REPUTATION` / `MSG_SELF_DEATH` / `MSG_SELF_KILL` / `MSG_TRAIN` / `MSG_THEW_STAMINA` / `MSG_MY_MONITOR` / `MSG_GUILD` 等 |

### 6.3 关键消息样本（已脱敏）

**拍团底薪**

```
type=MSG_ROOM
text=[房间][<角色名>·<区服>]：拍团目前总收入为：290500金，补贴总费用：16000金，
     实际可用分配金额：274500金， 分配人数：25， 每人底薪：10980金。
```

正则：`每人底薪：(\d+)金`。注意这是**四舍五入后的宣报值**，实际到账可能略低。

**物品分配**

```
type=MSG_ITEM
text=<角色名>将：[<物品名>]分配给<角色名>·<区服>。
```

**个人入包**

```
type=MSG_ITEM
text=你获得：[<物品名>] × 6。
msg=<text>text="你获得：" ...</text><text>text="[<物品名>]" ... eventid=513 userdata=<物品ID></text><text>text=" × 6。"...</text>
```

物品 ID 只在 `msg` 的 `userdata=` 里，`text` 中没有。

**购买（支出）**

```
type=MSG_ROOM / MSG_WHISPER
text=[<角色名>·<区服>]花费[<X>金砖<Y>金]购买了[<物品名>]
```

- 1 金砖 = 10000 金。
- 仅「花费…购买了」计支出；「记录给了」只是分配，不计支出。

**金币入账**

```
type=MSG_MONEY
text=你获得：1000。
msg 中按 <text> 节点拆分「金 / 银 / 铜」，需按节点颜色或后缀判断单位
```

- BOSS 击杀固定 10 金，需排除，否则会把「击杀次数」算成收入。

### 6.4 踩坑记录

| 坑 | 说明 |
|---|---|
| 时间单位 | `time` 是**秒**；JCL 是秒、前端/DB 多用毫秒，跨源比较前必须统一 |
| 多分库 | 同角色 `chat_log` 下可能有多份 `.db`，只查最新一份会漏 |
| 双频道回显 | 同一条购买消息可能同时出现在 `MSG_ROOM` 与 `MSG_WHISPER`，同物品+同金额+间隔 ≤3 秒需去重 |
| 中文查询 | 用 sqlite3 CLI 传中文参数会被控制台编码破坏，中文过滤要走 UTF-8 API（Node/Rust） |
| 无系统消息 | 该表**不记录** `MSG_SYS` 副本进出事件，无法靠它判断「何时进本」 |
| 文本双份 | `text` 适合正则，`msg` 适合取结构化字段，不要用 `msg` 做文字匹配（含 XML 属性噪音） |

---

## 7. 其他相关文件

### 7.1 GKP 记账（`*.gkp.jx3dat`）

- 命名：`YYYY-MM-DD-HH-MM-SS_<副本名>.gkp.jx3dat`，**文件名可解析**，内容不可读。
- 实测头部：`bd dc 00 29 1a df ce e5 …`，**不是** `CNDK`，也非明文 Lua，属二进制/加密容器。
- 结论：只能取「时间 + 副本名」，不能取金额/分配明细。`current.gkp.jx3dat` 同样不可读。

### 7.2 角色统计快照（`userdata.db`）

- 路径：`my#data\<UID>@zhcn_hd\userdata\userdata.db`，`data` 表。
- 键：`MY_RoleStatistics_RoleStat.tAlertTodayVal`，值是茗伊自定义序列化（非通用编码）：

```
t=表  s=GBK字符串(头 2 字节 uint16 长度)  n=double  b=布尔
```

- 可稳定取到：当前金钱、装分、角色名、区服、快照时间；快照里还有侠义值等字段，但只在角色登录时写入，非实时数据（应用的「侠行周」列已移除）。
- `!all-users` 下的 `config\settings.db` 存的是同一份数据的较旧副本。

### 7.3 加密无法解析的

| 文件 | 状态 |
|---|---|
| `manifest.jx3dat` | 加密（UUID 密钥 + 客户端算法），不可读 |
| `role_stat.jx3dat` / `task_stat.jx3dat` | 同上（完整历史统计） |
| `chatmonitor.jx3dat` | 同上 |
| `current.gkp.jx3dat` | 同上 |

> 不要尝试用「RC4 类流密码」猜测解密——具体算法封装在客户端 DLL 内，实测无法还原。

---

## 8. 三套战斗数据怎么选

| 维度 | 茗伊 JCL | 茗伊战斗统计 | 官方战斗统计 |
|---|---|---|---|
| 时间精度 | 秒 + 客户端毫秒 | 整场汇总 | 整场汇总 |
| 事件粒度 | 逐事件（30 类） | 按技能/目标汇总 | 按技能/目标汇总 |
| 战斗边界 | ✅ 首尾 type 1 明确 | 整场 | 整场 |
| 归属校验 | ✅ szUUID 含角色 UID | ✅ UUID 同源 | ⚠️ 仅含 dwID，需跨文件推断 |
| 副本 ID | ✅ type 1 第 4 字段 + 文件名 | ✅ `[20]` | ❌ 无 |
| 覆盖率 | 需玩家开启「战斗事件记录」 | 需插件导出 | 客户端自动产出（最全） |
| 文件体积 | 单场 0.4 – 34 MB | 0.3 – 5 MB | 0.2 KB – 265 KB |

**本项目选型**：`JCL`（战斗过程 + 副本归属）+ `chatlog`（经济结算），不用两份统计文件——因为自动扫描只需要「打没打、死没死、分了多少钱」，统计文件的技能级数据对本产品无收益，且解析成本高。

---

## 9. 与本仓库实现的对应关系

| 能力 | 文件 |
|---|---|
| JCL 扫描 / BOSS 击杀判定 / 缓存 | [`src-tauri/src/mingyi/drop_scanner.rs`](../src-tauri/src/mingyi/drop_scanner.rs) |
| 实时扫描（游戏运行中） | [`src-tauri/src/mingyi/drop_scanner/live.rs`](../src-tauri/src/mingyi/drop_scanner/live.rs) |
| 工资 / 结算归属 | [`src-tauri/src/mingyi/drop_scanner/settlement.rs`](../src-tauri/src/mingyi/drop_scanner/settlement.rs) |
| 试炼之地 JCL / 翻牌 | [`src-tauri/src/mingyi/drop_scanner/trial.rs`](../src-tauri/src/mingyi/drop_scanner/trial.rs) |
| 角色统计快照（userdata.db） | [`src-tauri/src/mingyi/role_snapshot.rs`](../src-tauri/src/mingyi/role_snapshot.rs) |
| 装备库（equip_stat.v4.db） | [`src-tauri/src/mingyi/equipment_library.rs`](../src-tauri/src/mingyi/equipment_library.rs) |
| 活跃检测 | [`src-tauri/src/mingyi/active_detector.rs`](../src-tauri/src/mingyi/active_detector.rs) |
| GKP 文件名解析 | [`src-tauri/src/gkp_parser.rs`](../src-tauri/src/gkp_parser.rs) |
| JCL 解析缓存表 | `jcl_cache(file_path, file_mtime, boss_name, fight_start_ms, fight_end_ms, is_kill, cached_at)` |

当前只解析 JCL 的 `1 / 8 / 9 / 21 / 28` 五类事件：

| 事件 | 用途 |
|---:|---|
| 1 | 战斗起止 + UID 归属 + MapID |
| 8 | NPC 名/模板 ID → 匹配运行时 dwID、识别「XX宝箱」 |
| 9 | 参战状态、`fCurrentLife=0` 作死亡候选 |
| 28 | 唯一真实死亡事件（`dwKiller=0` 极常见，只取死亡目标） |
| 21 | 有效伤害累加（血量溢出验证） |

---

## 10. 解析实现建议

### 10.1 推荐顺序

```
1. 定位目录（SeasunGame\Game\JX3\bin\zhcn_hd）
2. 枚举 JCL（文件名 GBK 解码 → 时间/副本/首领/模板ID）
3. 逐行扫描（按 TAB 切 5 次即得 6 列；只保留需要的事件类型）
4. GBK 解码事件体（只对保留类型解码）
5. 按 dwID 追踪实体：参战 / 血量 / 死亡 / 宝箱
6. 用 chatlog 补结算（时间窗 ±15s 内精确 10 金 + 掉落分配）
7. 结果 + 文件 mtime 写入缓存表
```

### 10.2 必守规则

1. **编码**：文件名与 JCL 正文都按 GBK；KLua 正文同样按 GBK；SQLite 按 UTF-8。
2. **时间**：JCL 第 3 列秒级、第 4 列客户端毫秒；chatlog `time` 秒级；DB 业务字段多为毫秒。比较前必须统一。
3. **CNDK**：先校验前 4 字节为 `CNDK`，再截掉 16 字节；长度用「文件长度 − 16」自校验。
4. **不要信任 ID 排序**：官方统计用 mtime；JCL 用 type 1 时间戳。
5. **稀疏表**：Lua 表跳过 `[n]=` 键遍历，不能线性假设。
6. **零值也要建实体**：`nValue=0` / `tSkill={}` 的空战斗文件真实存在。
7. **文件名不可改**：官方统计改名即失去配对能力。
8. **CRLF**：JCL 每行以 `\r\n` 结束，切分后 trim `\r`。

### 10.3 复现验证（本机已跑通）

```powershell
# 1) 官方统计分组校验：应为「场数 × 4」
$d = "E:\Game\SeasunGame\Game\JX3\bin\zhcn_hd\userdata\fight_stat"
(Get-ChildItem $d -File).Count      # 12900
(Get-ChildItem $d -Filter "log_1_0_*.jx3dat").Count   # 3225

# 2) JCL 头部 6 列
Get-Content "<某个.jcl>" -TotalCount 3 -Encoding Default
```

```js
// 3) KLua 正文提取（Node，显式 GBK 解码）
const fs = require('fs');
const b = fs.readFileSync(file);
if (b.subarray(0, 4).toString() !== 'CNDK') throw new Error('非 CNDK');
const body = new TextDecoder('gbk').decode(b.subarray(16));
console.log(body.slice(0, 200));   // 应以 return { 开头
```

---

## 11. 参考资料

- [魔盒 · 新版 JCL 数据分析使用说明](https://www.jx3box.com/tool/109248)
- [魔盒 · 茗伊战斗日志（JCL）数据说明文档](https://www.jx3box.com/tool/46269)
- [魔盒 · 茗伊战斗统计数据说明文档](https://www.jx3box.com/tool/46039)
- [魔盒 · 官方战斗统计数据说明文档](https://www.jx3box.com/tool/48720)
- [魔盒 · 魔盒战斗分析应用使用指南（小册）](https://www.jx3box.com/collection/235)
- 上游原始 wiki：[MY-Combat-Log-DS](https://github.com/tinymins/MY/wiki/MY-Combat-Log-DS) · [MY-Recount-Data-Structure](https://github.com/tinymins/MY/wiki/MY-Recount-Data-Structure)

> 上游文档最后更新于 2022-11 ~ 2026-07，与本机 2026-12 客户端实测存在 §3.4 / §5.4 所列差异，以实测为准。
