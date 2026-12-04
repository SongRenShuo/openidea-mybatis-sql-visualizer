# 提交稿：建图上限与发现上限都是 20,000，图必然饱和后第 20,001 个文件必报硬错误

> 状态：**已修复（2026-12-04）**：[#7985](https://github.com/l0ng-ai/openidea/issues/7985) 已关闭，
> 修复 [#8011](https://github.com/l0ng-ai/openidea/pull/8011)（merge `fe1838ac`）：图满后图外文件静默跳过、
> 不再调用插件的 `index_document`；发现阶段改为按路径排序取前 20,000；插件索引指南中英文补了覆盖说明。
> 上限仍是编译期常量（#5「配置入口」被明确拒绝）。**尚未随版本发布**：截至 2026-12-04 18:50，最新正式版
> 仍是 `v0.1.57`、nightly 最新 `v0.1.57-nightly.20261202.2`，两者都不含该修复，复测要等下一个 nightly。
> 证据基线 `v0.1.57`（tag 提交 `ceb020857a729c4d337ac8f400b4f7cf0a7d517f`，2026-12-03）。
> 运行实例：`0.1.58-nightly.20261203`（二进制已含 #6958 修复：`plugin navigation supports up to` 零命中）。
> 影响面：任何声明了 `documentIndexers` 且匹配文件数超过 20,000 的工程；不影响 < 20,000 的工程。
> 与 [#6940](https://github.com/l0ng-ai/openidea/issues/6940)（已修复）和
> [#7635](https://github.com/l0ng-ai/openidea/issues/7635)（标题措辞，已修复）**不重复**——本条是 #6958
> 落地后暴露出的建图阶段稳态缺陷。

## 标题

[Bug] 插件导航：建图上限 `MAX_FILES` 与发现上限 `MAX_NAVIGATION_FILES` 都是 20,000，图必然饱和后第 20,001 个文件必报 `navigation file limit reached`

## Environment

```text
关于 OpenIDEA
版本: 0.1.58-nightly.20261203（用户首次报告于 0.1.57 系）
平台: Windows 客户端（本地工程）

工程：https://github.com/SongRenShuo/mybatis-plus-sql-visualizer-demo
      （公开 MIT 演示仓；匹配部分是 cust-big-demo/、mp-big-demo/ 等生成语料）
规模：*.java 24,731 + *.xml 6,343 = 31,074（git 跟踪的 java+xml 为 28,664）

插件：MyBatis SQL Visualizer（songrenshuo.mybatis-plus-sql-visualizer），
声明了 contributes.documentIndexers.extensions = ["xml", "java"]
```

## Steps to reproduce

1. 打开 `mybatis-plus-sql-visualizer-demo`（`*.java` + `*.xml` 合计 31,074 个，远超 20,000）。
2. 安装任何声明了 `documentIndexers` 且扩展名含 `xml` 或 `java` 的插件。
3. 等导航发现完成——此时会先弹一次**正常**的截断提示：
   「插件导航仅覆盖 mybatis-plus-sql-visualizer-demo 中 31,074 个文件里的 20,000 个；可排除文件夹以缩小范围」。
4. 再打开或保存**任意一个不在那 20,000 个里的** `.java` / `.xml` 文件。
5. 右下角弹出**第二条**通知：标题「插件导航索引未完成」，正文
   `IpcError: navigation file limit reached`。

## Expected behavior

按 #6958 已经确立的口径（截断优先于拒绝），建图阶段也应当**分档降级**，而不是对第 20,001 个文件返回硬错误：

- 图满之后，**已在图中**的文件继续正常更新（编辑、保存、跳转、gutter 图标全部照旧）；
- **图外**的文件静默跳过，不弹通知——用户已经收到过一条截断提示，不需要每次编辑再被警告一次；
- 如果确实要提示，应当说明「该文件不在已覆盖的 20,000 个之内」，并复用截断那条正文的收窄建议。

## Actual behavior

`navigation.rs:317-319` 直接 `return Err(IdeError::unavailable("navigation file limit reached"))`，
这个 `IdeError` 经 IPC 回到前端后被 `navigation.ts:47` 的 `body: String(error)` 原样透传，
于是用户看到的是**英文原始错误**：

```text
插件导航索引未完成
IpcError: navigation file limit reached
```

而 `IpcError` 只是 `Error` 的子类名（`src/platform/ipc.ts:18-25` 设 `this.name = "IpcError"`），
对用户没有任何信息量：不说哪个工程、不说上限多少、不说该文件是被截断掉的、也不说怎么处理。

对用户可见的后果（装 MyBatis SQL Visualizer 实测）：

- **「查找用法 / 重命名」在窗口外文件上直接失败**，抛
  `Plugin indexes could not be updated; see the plugin notification`（`navigation.ts:207-209`）；
- 窗口外文件**没有 gutter 导航图标**（该文件未进图，且 `failed` 里的路径还会被
  `invalidatePluginMarkers` 摘掉，`navigation.ts:130`）；
- 点「不再显示」会**静音整个 `plugins` 通知组**（`notificationStore.ts:63-76` 的 `suppressGroup`），
  连真正的插件告警一起关掉。

## Root cause

### 1. 两个上限相等 → 图必然恰好饱和 → 第 20,001 个路径必错

```rust
// crates/ide-host/src/plugins/index_ops.rs:20
const MAX_NAVIGATION_FILES: usize = 20_000;   // 发现阶段：返回给前端的候选路径数
// crates/ide-host/src/plugins/navigation.rs:15
const MAX_FILES: usize = 20_000;              // 建图阶段：每插件每工程图的文件数
```

推导（不需要运行时观测，纯代码可证）：

1. 匹配文件数 `N > 20_000` → 发现阶段 `first_in_scope()`（`index_ops.rs:23-29, 57-60`）
   截断到**恰好 20,000**，前端拿到 20,000 个路径（`truncated = total > files.len()`）；
2. 前端逐批 8 个（`navigation.ts:92`）送 `pluginNavigationIndex`，图被装满这 20,000 个；
3. 此时 `graph.files.len() == MAX_FILES`；
4. 之后**任何**第 20,001 个不同路径 → `navigation.rs:317` 的条件
   `graph.files.len() >= MAX_FILES && !graph.files.contains_key(path)` 成立 → 必报错。

第 20,001 个路径的三个现实来源，都不需要用户做异常操作：

- `navigation.ts:159` `queue([...views.values()], true)` —— **当前打开的文件**；只要它不在那 20,000 里就必中；
- `navigation.ts:249-252` `onIdeEvent("fsChanged")` —— 保存 / 外部改动 / 新建文件；
- `navigation.ts:199` `if (failed.size) queue([...failed])` —— 失败集合在每次 `documentIndexSync` 时重排队。

> 注意：工程**恰好** 20,000 个时不会触发（图装满即全覆盖，`contains_key` 恒真）。
> 触发条件是 `N > 20,000` 且存在窗口外路径。
>
> 换句话说：#6958 之前发现阶段整份拒绝，图永远装不满，这条错误**在实践中不可达**；
> #6958 之后图必然装满，这条错误变成了大工程的**稳态**。#6940 的修复是对的，
> 它只是把 `MAX_FILES` 这道闸门从「死代码」变成了「每天都会走到的代码路径」。

### 2. 上限检查发生在插件 WASM 调用**之后** → 每次编辑白跑一遍索引

```rust
// crates/ide-host/src/plugins/navigation.rs
let result = actor.call(None, move |rt| rt.index_document(&owned_path, &owned_text, &symbols, ctx));  // :259
…
let mut index = self.navigation.lock();                                                               // :303
…
if graph.files.len() >= MAX_FILES && !graph.files.contains_key(path) {                                // :317
    return Err(IdeError::unavailable("navigation file limit reached"));                                // :318
}
```

图满之后，用户每次编辑窗口外文件，插件都要完整跑一遍 `index_document`（我们这边是解析 XML/Java、
产定义/引用/标记/别名），然后结果被直接丢弃。上限判断完全可以提到 `actor.call` 之前
（`graph` 的 key 在 `:313` 就确定了，`plugin.id()` 也不依赖插件返回值）。

### 3. `?` 把整批剩下的文件一起丢掉

```rust
// crates/ide-host/src/plugins/index_ops.rs:148
plugins.index_navigation( … )?;
```

一个路径报错 → 本批剩下的路径**全部不处理**（宿主侧上限 16 个/批，`index_ops.rs:89`；
前端实际每批 8 个，`navigation.ts:92`）。前端在 `navigation.ts:109-119` 的 catch 里把**整批**
路径标进 `failed`，包括那些根本没试过的，然后这些路径每次 `documentIndexSync` 都被重排队（`:199`）。

### 4. 错误正文原样透传，用户读不懂

`navigation.ts:47` `body: String(error)` → `IpcError: navigation file limit reached`。
#6958 已经把**截断**路径改成整句 `tx` 模板并给了收窄建议（`navigation.ts:60`），
但**错误**路径仍然是把英文 `IdeError.message` 直接抛给用户。

### 5. 附带：截断窗口不是稳定的「前 20,000 个」

`crates/ide-index/src/lib.rs:263-274` 的 `files_with_extensions` 遍历
`data.files.iter().flatten()`，而 `data.files` 是 `Vec<Option<FileEntry>>`
（`crates/ide-index/src/data.rs:576`），按**索引槽位顺序**而非路径排序。
所以「哪些文件有导航」是任意且可能随重建索引变化的，不是文档暗示的稳定前缀。
（与文档 `docs/en/plugins/guides/indexing.mdx:152`「20,000 files per graph」的表述不冲突，
但会让用户觉得「上次能跳的文件这次不能跳了」。）

## Suggested fix

按独立性拆开，可以一个 PR 或分开：

1. **图满后静默跳过，不要 Err**（`navigation.rs:317`）。这是主要修复：
   已覆盖的文件继续正常更新，图外文件 `return Ok(())` 直接跳过。
   如果需要一个信号，让 `index_navigation` 返回一个
   `enum Indexed { Added, SkippedFull }` 之类的值，由调用方汇总后决定是否提示一次，
   而不是每个文件抛一次 `IdeError`。
2. **把上限判断提到 `actor.call` 之前**（`navigation.rs:259` 之前）。
   图满时连插件都不用调，省掉每次编辑的一次 WASM 往返。
3. **不要用 `?` 丢整批**（`index_ops.rs:148`）。单文件失败应记入本批的失败列表并继续处理剩余路径，
   或至少让前端只把真正失败的路径标进 `failed`。
4. **错误正文走整句模板**，与 #6958 给截断路径的做法一致：说明「该文件不在已覆盖的 N 个之内」，
   并复用「可排除文件夹以缩小范围」的建议。
5. （可选）**给上限一个配置入口**。20,000 对生成语料占多数的 Java 仓偏紧；
   哪怕只在 settings 里提供一个「导航索引最多覆盖 N 个文件」的数值项，
   或允许插件在 `documentIndexers` 声明里给出建议上限，都比编译期写死好。
   目前既无 settings key 也无环境变量（`grep -rn "\"navigation\." crates/` 零命中），
   插件侧也**完全感知不到**图是否已满（`index_document` 的入参里没有这个信息，结果被丢弃也没有回执）。
6. （可选）**截断窗口按路径排序**（`ide-index/src/lib.rs:263`），让「覆盖哪些文件」可预测，
   并优先覆盖当前打开/最近编辑的文件——现在窗口是索引槽位顺序，用户会觉得随机。

## Additional context

- 已在 [#6940](https://github.com/l0ng-ai/openidea/issues/6940) 下跟进过发版节奏，维护者回复「基本上是每两天发一次，可以提前下载 nightly 版本」；本条**不是**等正式版就能消失的问题 —— 在已含 #6958 的 `0.1.58-nightly.20261203` 上仍可稳定复现（见 Environment）。
- 我们是从用户截图反查过来的，一开始怀疑插件算错了导航边数。实测确认跟我们产出的边数无关：
  上限卡在**文件数**，不是关联数（`navigation association limit reached` 是另一道 200,000 的闸门，本次未触发）。
- 这条上限对**任何**声明了 `xml`/`java` 文档索引器的插件都一样，不是本插件特有
  （`navigation.rs:222-233` 按 `declaration(p).extensions` 筛选，每个插件各建一张图、各自撞同一个 `MAX_FILES`）。
- 本插件不受影响的降级路径：我们的 gutter 图标和 `definition` 跳转走 `nav.localMarkers` / `nav.enabled`
  的**本地扫描**（`src/providers/nav.rs:53-69`、`src/providers/gutter.rs:989`），
  不查宿主图，所以现象是「图标在、跳转在，但查找用法坏了」——很难归因，这也是希望上游修静默降级的原因之一。
- 一个可复现的判据：如果工程匹配文件数**恰好** 20,000，不会出现这条错误；21,636（我们 2026-12-03 的规模）
  偶发；31,074（当前规模）必现。这可以当作回归测试的边界用例。
