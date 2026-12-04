# Issue 草稿：插件导航在 20,000 文件时整体失败

状态：**已修复并在预发布验证**——[openidea#6940](https://github.com/l0ng-ai/openidea/issues/6940) 已关闭为
`closed / completed`，实现 PR [#6958](https://github.com/l0ng-ai/openidea/pull/6958) 合并于
`ac88059`（2026-11-30）。`v0.1.57-nightly.20261202.2`（2026-12-02 18:55Z）已含该修复，
2026-12-03 真机实测通过；**`v0.1.57` 正式版（2026-12-03 05:59Z）已到货**，该 tag 的
`crates/ide-host/src/plugins/index_ops.rs` 里已无 `supports up to 20,000` 字符串。行为变化见文末「上游处置」与「真机复验」
证据基线：checkout `dfea6d2c1`（main），运行版本 0.1.55（`v0.1.55` 是报告时最新 release）
模板：`.github/ISSUE_TEMPLATE/bug_report.yml`（Bug report）

截图以 GitHub 原生附件形式挂在 issue 正文顶部（`user-attachments/assets/081f9554-…`）。
截图内容：OpenIDEA 通知气泡，标题「插件导航索引未完成」，正文
`IpcError: plugin navigation supports up to 20,000 matching 个文件`。

---

## 标题

插件导航：项目里 xml+java 超过 20,000 个时整份索引被拒，且提示既不说哪个工程也不说命中多少

## Environment

```text
关于 OpenIDEA
版本: 0.1.55
平台: Windows 客户端（本地工程）

工程：https://github.com/SongRenShuo/mybatis-plus-sql-visualizer-demo
      （公开 MIT 演示仓；触发部分是 cust-big-demo/ 与 mp-big-demo/）
类型：Gradle / Maven 多模块 Java 演示仓
规模：*.xml + *.java 共 28,684 个（git 跟踪 19,546、未跟踪 9,089、被忽略 49）

插件：MyBatis SQL Visualizer（songrenshuo.mybatis-sql-visualizer），
声明了 contributes.documentIndexers.extensions = ["xml", "java"]
```
## Steps to reproduce

1. 打开 https://github.com/SongRenShuo/mybatis-plus-sql-visualizer-demo（公开 MIT 仓，
   `*.xml` + `*.java` 合计 28,684 个）。
2. 安装任何声明了 `documentIndexers` 且扩展名包含 `xml` 或 `java` 的插件。
3. 打开该工程，等索引完成。
4. 右下角弹出通知：标题「插件导航索引未完成」，正文
   `IpcError: plugin navigation supports up to 20,000 matching 个文件`。

## Expected behavior

两种都行，但至少要一种：

- **A（推荐）** 截断到 20,000 个并继续建图，通知里说明「已处理前 20,000 个」；插件的导航至少在大工程的
  一部分文件上可用。
- **B** 拒绝，但在提示里说清「哪个工程、命中多少个、上限多少」，并指明用户可以怎么收窄
  （`files.exclude` 或把子模块单独打开）。

现在的行为是二者皆无：整份索引被拒，插件在这个工程里一个文件都拿不到导航，提示也不给任何可操作信息。

## Actual behavior

`plugin_navigation_files` 直接返回 `IdeError::unavailable`，前端的发现流程 `discoveryFailed = true`，
之后所有 `whenSynced` 调用抛
`Plugin indexes could not be updated; see the plugin notification`。

对用户可见的后果（在装了 MyBatis SQL Visualizer 的前提下实测）：

- 宿主那份导航图完全建不起来 → 「查找引用 / usages」在这类工程里报错；
- 插件自己画的 gutter 图标和 `definition` 跳转**不受影响**（插件用 `nav.localMarkers` 自己在当前文档里扫），
  所以现象是「图标在、跳转在，但引用查找坏了」——很难归因。

## 根因

### 1. 上限是「匹配文件数」而不是「插件产出的边数」

`crates/ide-host/src/plugins/index_ops.rs:30-33`：

```rust
let files = project.index.files_with_extensions(&extensions, 20_001);
if files.len() > 20_000 {
    return Err(IdeError::unavailable("plugin navigation supports up to 20,000 matching files"));
}
```

取 20,001 只为探测越界，然后**整份返回 Err**——一个文件都不给。真正的预算问题（
`crates/ide-host/src/plugins/navigation.rs:16-17` 的 `MAX_FILES` / `MAX_EDGES = 4096`）是在发现之后
逐文件索引时才逐个校验的，本来就有分档能力；发现阶段这道闸门把大工程一刀切掉，等于放弃了分档。

### 2. 计数把 gitignore 忽略的文件也算进去了（与相邻查询不一致）

`crates/ide-index/src/lib.rs:260-273`：

```rust
/// Bounded file inventory for background plugin indexers; honors the same
/// project/exclude scope as search and never walks the filesystem.
pub fn files_with_extensions(&self, extensions: &[String], limit: usize) -> Vec<PathBuf> {
    self.shared
        .data
        .read()
        .files
        .iter()
        .flatten()
        .filter(|f| f.path.extension()...)
        .take(limit)
        ...
}
```

文档注释说「honors the same project/exclude scope as search」，但实现里**没有 `!f.ignored`**。同一个 impl
里相邻的两个查询都过滤了：`files_named`（`:303`）、`files_matching`（`:323`）。而
`crates/ide-index/src/filter.rs:5-7` 的设计写明「Git-ignored files and folders are listed by name only:
Go to File finds them without reading their contents or indexing their symbols」——按这个口径，
ignored 文件不该进插件导航的候选集。

它们确实进了 `files` 表：`crates/ide-index/src/worker.rs:803-808` 对 `ParsedOutcome::New` 无条件
`inserts.push(...)`，`crates/ide-index/src/data.rs:771-772` 无条件 `file_count += 1`，没有按 `ignored` 特判。

本例里被忽略的 xml/java 只有 49 个，不影响结论（28,684 本身已远超），但口径不一致会在「刚好卡在
2 万附近」的工程里决定成败，且是纯代码缺陷，修起来只是加一个 filter 条件。

### 3. 提示文案被逐词翻译成了中英混排

截图里是 `20,000 matching 个文件`。错误正文经 `src/features/plugins/navigation.ts:47` 原样透传
（`body: String(error)`），随后被宿主的**源文本词典**逐词替换：`src/platform/locales/text/zh.json:5174`
有 `"files": "个文件"`。`src/platform/i18n.ts:14-17` 说明这套机制是「English → translation」按整串匹配，
但 `files` 这种单字条目会被当成独立词条命中，于是英文错误正文被切开重排。

同一条通知的标题「插件导航索引未完成」是正常翻译的（走 `locales/zh.json` 键），正文却是英文原文被逐词
替换——两种情况混在同一个气泡里，观感上是坏的，也让用户以为插件自己拼了句怪话。

## 建议

按独立性拆开，可以一个 PR 或分开：

1. **发现阶段截断而不是拒绝**（`index_ops.rs`）：`files_with_extensions` 已经 `take(limit)`，
   去掉 Err 分支，把「是否截断」作为 `NavigationFiles` 的一个字段返回，前端在通知里显示
   「已处理 20,000 / 28,684」。后续逐文件索引本来就有 `MAX_FILES`/`MAX_EDGES` 逐档校验，不会失控。
2. **补 `!f.ignored`**（`lib.rs:262`）：与 `files_named`/`files_matching` 对齐，并把注释和实现统一。
3. **错误正文不要走逐词词典**：`report()` 里对 `IdeError` 文案要么按整串提供翻译条目，要么原样显示
   英文并在标题上标明。单字词条（`files`、`in`、`up to`）进源文本词典迟早会在别的句子里错位。

另外，通知里建议带上工程名——多窗口同时开着几个大工程时，用户现在不知道该去收窄哪一个。

## Additional context

- 这条通知只在打开超大工程时出现，不影响插件本身的其他功能；我们是从用户截图反查过来的，
  一开始怀疑是插件算错了导航边数，实测发现跟我们产出的边数无关（插件的 `nav.localMarkers`
  默认自己画图标，宿主图建不起来也照常工作）。
- 我们用的是自己声明 `documentIndexers` 的插件，但这个上限对任何声明了 `xml`/`java` 文档索引器的
  插件都一样，不是本插件特有。
- 关于逐词词典那条：`src/platform/locales/text/zh.json` 里像 `"files": "个文件"` 这样的量词条目
  （还有 `"matching"` 没译，所以是 `matching 个文件`）在拼接语境下必然读不通，建议整体审一遍
  这类单字条目的用法。

## 上游处置（2026-11-30）

提交 8 分钟后协作者 `wildcatDownstairs` 认领，5 小时后 PR #6958 合并（`ac88059`），三档建议全部落地，
issue 关闭为 `completed`。逐条对照：

| 本仓建议 | 上游落地 | 与建议的差异 |
| --- | --- | --- |
| 1. 发现阶段截断而不是拒绝 | `index_ops.rs` 去掉 Err 分支，`MAX_NAVIGATION_FILES = 20_000`，先按 `in_scope` 过滤再截断；`NavigationFiles` 新增 `total` / `truncated` 两个字段（`u32` / `bool`，取不到精确值时 `u32::MAX`） | 比建议多做一步：把「工程 scope 过滤」提到截断之前，范围外文件不占名额、也不计数 |
| 2. 补 `!f.ignored` | `ide-index/src/lib.rs:270`（合并提交 `ac88059`）加 `.filter(|f| !f.ignored)`，注释同步写明「leaves VCS-ignored files out」，并加了一条 `Go to File` 仍列出、插件导航不列的对照测试 | 一致 |
| 3. 错误正文不走逐词词典 | 截断时改成一条独立 `tx` 整句：`Plugin navigation covers {count} of {total} files in {project}; exclude folders to narrow it`，中英各一条 catalog 条目；正常/报错两条通知都带工程名 | 未审全部单字词条，只修本条。根因也查清了：`txTemplate` **按最长字面量优先**匹配，`"{count} files"` 会先于 `"{name}: {error}"` 命中，且占位符匹配任意文本——所以只翻译出一个 `files`。这条比本仓原文的推断更精确，详见 PR 正文 |
| 通知带工程名 | 已做（`project.displayName || project.name`） | 一致 |

行为变化（装上含 `ac88059` 的版本之后）：

- 超过 20,000 个匹配文件不再整图拒绝：取**范围内、非 git-ignored 的前 20,000 个**建图，usages 在这部分文件上恢复可用；
- 实际截断时弹一次警告「插件导航仅覆盖 <工程名> 中 M 个文件里的 N 个；可排除文件夹以缩小范围」，同一轮只弹一次（`reportedTruncated`），重新发现时复位；
- 逐文件预算未动：`navigation.rs` 的 `MAX_FILES = 20_000`（整图文件数，超了报 `navigation file limit reached`）、
  `MAX_EDGES = 4096`（单文件边数）照旧逐档校验；整图 **200,000 关联**上限也还是硬闸（`navigation association limit reached`，
  超了整图不更新）。本次修复只解开了「发现阶段因文件数超限整份拒绝」这一道，关联上限不变。

## 真机复验（2026-12-03，`v0.1.57-nightly.20261202.2`）

- 工程：`mybatis-plus-sql-visualizer-demo`；匹配文件 **21,636**（已排除范围外与 git-ignored）。
- 结果：不再整份拒绝；导航图覆盖前 **20,000** 个，弹一次警告：
  「插件导航仅覆盖 mybatis-plus-sql-visualizer-demo 中 21,636 个文件里的 20,000 个；可排除文件夹以缩小范围」。
- 代码核对：`crates/ide-host/src/plugins/index_ops.rs` 的 `MAX_NAVIGATION_FILES = 20_000` 与
  `first_in_scope()` 先过滤再 `truncate`；`src/features/plugins/navigation.ts:51-60` 的 `reportTruncated()`
  生成上述整句，同一轮只弹一次。
- 仍存在的两点（非本缺陷）：
  1. 硬上限仍是 20,000，余下 1,636 个文件不覆盖；提示已给出「排除文件夹」的收窄办法。
  2. 截断路径的**标题**仍是「插件导航索引未完成」，与正文「仅覆盖 N/M」矛盾；建议上游把截断与错误分成两个标题。
