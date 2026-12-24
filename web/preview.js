/*
 * The SQL preview workbench, as one ES module with two mount points:
 *
 * - `web/log-panel.html` imports it and mounts it on the fifth tab
 *   (`#panelPreview`), so the preview lives inside the log panel exactly as the
 *   IntelliJ edition's "SQL 预览" tab lives inside the SQL Log tool window;
 * - `web/preview.html` mounts it as a page of its own, the page the API 1.18
 *   dialog (`sqlv-preview`) loads.
 *
 * The layout follows the IntelliJ edition's `SqlPreviewPanel` / `SqlPreviewDialog`:
 * a meta row (dialect / type / table / source) with the text toolbar on its
 * right, the performance-advice line under it, the parameter column beside the
 * SQL editor, and a status line. The dialog adds the reference's bottom action
 * row (Execute / Copy / Copy-and-close / Cancel). The input half is the tab
 * mount's own affordance and is hidden in the dialog, where the reference shows
 * only the rendered statement.
 *
 * `mountPreview(root, deps)` builds the workbench inside `root`, wires every
 * control, and returns an object with `applyTab(tab)` — the render entry the
 * host's state push drives. All selectors are scoped to `root`, so a future page
 * could mount two instances without the ids colliding.
 *
 * The module is strict (modules always are) and touches no storage and no
 * network: the packaged page runs in an `<iframe sandbox="allow-scripts">` with
 * an opaque origin, where browser storage, cookies and network requests do not
 * exist at all. Its only channel is `openidea.postMessage` /
 * `openidea.onMessage`.
 */

import { into as highlightInto, installStyles } from './sql-highlight.js';

/* The workbench markup. One template, both mount points: the panel page and the
   standalone page show exactly the same DOM. Parsed with `DOMParser` and
   imported node by node — the markup never goes through an HTML-string sink,
   so nothing here can become a script or a markup-injection channel. */
const TEMPLATE = `<!-- Input half (tab mount only): the standalone page actions. -->
<div class="pv-pane pv-top" id="pvPaneTop">
  <div class="pv-toolbar pv-input-toolbar">
    <button id="pvResolve" class="btn" type="button"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M13.5 7.13397C14.1667 7.51888 14.1667 8.48112 13.5 8.86602L4.5 14.0622C3.83333 14.4471 3 13.966 3 13.1962L3 2.80385C3 2.03405 3.83333 1.55292 4.5 1.93782L13.5 7.13397Z" fill="none" stroke="var(--openidea-success)"/></svg><span data-btnlabel></span></button>
    <button id="pvFormat" class="btn" type="button"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><rect x="2" y="12" width="12" height="1" rx="0.5" fill="currentColor"/><rect x="6" y="6" width="8" height="1" rx="0.5" fill="currentColor"/><rect x="6" y="9" width="8" height="1" rx="0.5" fill="currentColor"/><rect x="2" y="3" width="12" height="1" rx="0.5" fill="currentColor"/><path d="M2.8 6.1C2.64849 5.98637 2.44579 5.96809 2.27639 6.05279C2.107 6.13749 2 6.31062 2 6.5V9.5C2 9.68939 2.107 9.86252 2.27639 9.94722C2.44579 10.0319 2.64849 10.0136 2.8 9.9L4.8 8.4C4.9259 8.30558 5 8.15738 5 8C5 7.84262 4.9259 7.69443 4.8 7.6L2.8 6.1Z" fill="currentColor"/></svg><span data-btnlabel></span></button>
    <button id="pvLoadFile" class="btn" type="button"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path fill-rule="evenodd" clip-rule="evenodd" d="M10.0775 2.44037C10.1656 2.12093 9.97809 1.79054 9.65866 1.70242C9.33922 1.6143 9.00882 1.80182 8.9207 2.12126L5.76529 13.5596C5.67717 13.8791 5.86469 14.2095 6.18412 14.2976C6.50356 14.3857 6.83396 14.1982 6.92208 13.8788L10.0775 2.44037ZM5.41281 4.66699C5.61982 4.92575 5.57786 5.30332 5.31911 5.51033L1.96049 8.19723L5.31911 10.8841C5.57786 11.0911 5.61982 11.4687 5.41281 11.7275C5.20581 11.9862 4.82823 12.0282 4.56947 11.8212L0.625202 8.66575L0.0395508 8.19723L0.625202 7.7287L4.56947 4.57329C4.82823 4.36628 5.20581 4.40823 5.41281 4.66699ZM10.5872 11.7275C10.3802 11.4687 10.4222 11.0911 10.6809 10.8841L14.0395 8.19725L10.6809 5.51035C10.4222 5.30334 10.3802 4.92577 10.5872 4.66701C10.7942 4.40825 11.1718 4.3663 11.4305 4.57331L15.3748 7.72872L15.9605 8.19725L15.3748 8.66577L11.4305 11.8212C11.1718 12.0282 10.7942 11.9862 10.5872 11.7275Z" fill="currentColor"/></svg><span data-btnlabel></span></button>
    <button id="pvClear" class="btn" type="button"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path fill-rule="evenodd" clip-rule="evenodd" d="M7 2H9C9.55228 2 10 2.44772 10 3H6C6 2.44772 6.44772 2 7 2ZM5 3C5 1.89543 5.89543 1 7 1H9C10.1046 1 11 1.89543 11 3H13C13.5523 3 14 3.44772 14 4V5V6H13V13C13 14.1046 12.1046 15 11 15H5C3.89543 15 3 14.1046 3 13V6H2V5V4C2 3.44772 2.44772 3 3 3H5ZM11 4H10H6H5H3V5H4H12H13V4H11ZM4 6H12V13C12 13.5523 11.5523 14 11 14H5C4.44772 14 4 13.5523 4 13V6ZM6.5 7C6.22386 7 6 7.22386 6 7.5V11.5C6 11.7761 6.22386 12 6.5 12C6.77614 12 7 11.7761 7 11.5V7.5C7 7.22386 6.77614 7 6.5 7ZM9 7.5C9 7.22386 9.22386 7 9.5 7C9.77614 7 10 7.22386 10 7.5V11.5C10 11.7761 9.77614 12 9.5 12C9.22386 12 9 11.7761 9 11.5V7.5Z" fill="currentColor"/></svg><span data-btnlabel></span></button>
    <button id="pvOpenDialog" class="btn" type="button"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path fill-rule="evenodd" clip-rule="evenodd" d="M7.00002 3H12C12.5523 3 13 3.44772 13 4V12C13 12.5523 12.5523 13 12 13H7.00002V3ZM6.00002 2H7.00002H12C13.1046 2 14 2.89543 14 4V12C14 13.1046 13.1046 14 12 14H7.00002H6.00002H4C2.89543 14 2 13.1046 2 12V4C2 2.89543 2.89543 2 4 2H6.00002ZM6.00002 13H4C3.44772 13 3 12.5523 3 12V4C3 3.44772 3.44772 3 4 3H6.00002V13Z" fill="currentColor"/><rect x="8" y="5" width="4" height="1" rx="0.5" fill="currentColor"/><rect x="8" y="7.5" width="4" height="1" rx="0.5" fill="currentColor"/><rect x="8" y="10" width="4" height="1" rx="0.5" fill="currentColor"/></svg><span data-btnlabel></span></button>
    <!-- Lane L48: shown only in the dialog page, where the host offers the
         dialog object; the tab mount leaves it hidden. -->
    <button id="pvClose" class="btn pv-btn-text" type="button" hidden><span data-btnlabel></span></button>
  </div>
  <div class="hint" id="pvInputHint"></div>
  <textarea id="pvInput" spellcheck="false" autocomplete="off"></textarea>
</div>

<div class="pv-splitter" id="pvSplitter" role="separator" aria-orientation="horizontal"
     tabindex="0"></div>

<div class="pv-pane pv-preview">
  <!-- The reference's meta row and toolbar share one line: meta left (the
       half that gives way), actions right (fixed width). Every segment is a
       fixed label plus a value that owns the ellipsis budget. -->
  <div class="pv-toprow" id="pvTopRow">
    <div class="pv-meta">
      <span class="pv-chip" id="pvDialectChip"></span>
      <span class="pv-meta-item pv-kind" id="pvKindWrap"><span class="pv-meta-label" id="pvKindLabel"></span><span class="pv-meta-value" id="pvKindValue"></span></span>
      <!-- The reference names the table; this render has no table metadata, so
           the segment stays hidden rather than guessing one from the SQL. -->
      <span class="pv-meta-item pv-table" id="pvTableWrap" hidden><span class="pv-meta-label" id="pvTableLabel"></span><span class="pv-meta-value" id="pvTableValue"></span></span>
      <!-- The provenance cell (W43). The reference's 来源 is the *source
           language* (HQL（已转换）), which this build has no field for; what
           belongs in a meta cell is still an identity, not a path. So: for a
           SQL-log row, 类名#方法; for a render opened from the reader's own
           file, nothing at all — the file is already open in front of them,
           and the path stays in the tooltip / dataset for the share dialog. -->
      <span class="pv-meta-item pv-source" id="pvSource" hidden><span class="pv-meta-label" id="pvSourceLabel"></span><span class="pv-meta-value" id="pvSourceValue"></span></span>
      <!-- T-对齐原版（2026-12-24）：调用栈内联摘要（原版 SqlPreviewPanel 的 meta 行
           调用栈: <摘要>）——只有 agent 通道的日志行带 stackDigest；悬停弹层承接完整帧。 -->
      <span class="pv-meta-item pv-stack" id="pvStack" hidden><span class="pv-meta-label" id="pvStackLabel"></span><span class="pv-meta-value" id="pvStackValue"></span></span>
      <!-- Statement picker (lane L45): only a mapper render offers it. -->
      <span class="pv-statement-wrap" id="pvStatementWrap" hidden>
        <label class="muted" id="pvStatementLabel" for="pvStatement"></label>
        <select id="pvStatement" class="btn"></select>
      </span>
      <span class="pv-badge" id="pvConfidence" hidden></span>
    </div>
    <div class="pv-toolbar" id="pvToolbar">
      <!-- Statement type (the reference shows it only when more than one
           consumption form exists); kept hidden when there is nothing to
           switch, never faked. -->
      <button id="pvStmtType" class="btn pv-btn-text" type="button" hidden><span data-btnlabel></span></button>
      <!-- The display switches: four icon buttons, their labels in the
           title / aria-label attributes (the reference's icon toolbar, and the
           same rule the input half already follows). Compact / multi-line is
           one toggle whose label names the mode a click switches to. -->
      <span class="pv-toolbar-group" role="group" id="pvDisplayGroup">
        <button id="pvMode" class="btn pv-btn-icon" type="button" aria-pressed="false"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false" stroke="currentColor" stroke-width="1.2"><path d="M2.5 4h11M2.5 8h11M2.5 12h11"/></svg><span data-btnlabel></span></button>
        <button id="pvFormatPreview" class="btn pv-btn-icon" type="button"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><rect x="2" y="12" width="12" height="1" rx="0.5" fill="currentColor"/><rect x="6" y="6" width="8" height="1" rx="0.5" fill="currentColor"/><rect x="6" y="9" width="8" height="1" rx="0.5" fill="currentColor"/><rect x="2" y="3" width="12" height="1" rx="0.5" fill="currentColor"/><path d="M2.8 6.1C2.64849 5.98637 2.44579 5.96809 2.27639 6.05279C2.107 6.13749 2 6.31062 2 6.5V9.5C2 9.68939 2.107 9.86252 2.27639 9.94722C2.44579 10.0319 2.64849 10.0136 2.8 9.9L4.8 8.4C4.9259 8.30558 5 8.15738 5 8C5 7.84262 4.9259 7.69443 4.8 7.6L2.8 6.1Z" fill="currentColor"/></svg><span data-btnlabel></span></button>
        <button id="pvKeywordWrap" class="btn pv-btn-icon" type="button" aria-pressed="false"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false" stroke="currentColor" stroke-width="1.2"><path d="M2.5 3.5h11M2.5 12.5h11"/><path d="M2.5 8h8.5a2 2 0 0 0 0-4H8"/><path d="M9.6 2.2 11.8 4 9.6 5.8"/></svg><span data-btnlabel></span></button>
        <button id="pvVertical" class="btn pv-btn-icon" type="button" aria-pressed="false"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false" stroke="currentColor" stroke-width="1.2"><rect x="2.5" y="3" width="11" height="4" rx="1"/><rect x="2.5" y="9" width="11" height="4" rx="1"/></svg><span data-btnlabel></span></button>
      </span>
      <span class="pv-toolbar-sep" aria-hidden="true"></span>
      <!-- Explain (B-02): the explain command's report — read-only gate,
           engine probe, what a plan still needs — written to the Output
           channel, with the outcome restated in the status line. It enables
           only for a render that has a statement. -->
      <button id="pvExplain" class="btn" type="button"><span data-btnlabel></span></button>
      <button id="pvRefresh" class="btn" type="button"><span data-btnlabel></span></button>
      <span class="pv-more-wrap">
        <button id="pvMore" class="btn" type="button" aria-haspopup="true"
                aria-expanded="false"><span data-btnlabel></span></button>
        <div class="pv-more-menu" id="pvMoreMenu" role="menu" hidden>
          <!-- Below 640 px the action row folds Explain in here instead of
               cropping it: one action, one entry, never a cut button. -->
          <button id="pvMoreExplain" class="pv-more-item" type="button" role="menuitem"></button>
          <!-- B-01: seven low-frequency actions, every one of them wired. The
               four the old fold kept disabled are gone rather than dead:
               rollback needs table/primary-key metadata the panel never has
               (see the rollback_refuses_without_primary_key_metadata case), a data-source
               switch needs a data-source backend this build has none of, a
               replay script needs an execution channel (this plugin runs no
               SQL), and column qualifying would have to be resolved by the
               renderer. What replaced them works locally: the AI-context pair
               composes a text block on the clipboard and the blast-radius entry
               reports what the statement text alone decides. -->
          <button id="pvImportParams" class="pv-more-item" type="button" role="menuitem"></button>
          <button id="pvDiff" class="pv-more-item" type="button" role="menuitem"></button>
          <button id="pvShare" class="pv-more-item" type="button" role="menuitem"></button>
          <button id="pvExport" class="pv-more-item" type="button" role="menuitem"></button>
          <button id="pvAiContext" class="pv-more-item" type="button" role="menuitem"></button>
          <button id="pvAiContextIds" class="pv-more-item" type="button" role="menuitem"></button>
          <button id="pvDmlImpact" class="pv-more-item" type="button" role="menuitem"></button>
          <!-- B-60: 回滚计划（只读弹框，不执行）。 -->
          <button id="pvRollback" class="pv-more-item" type="button" role="menuitem"></button>
          <!-- D-23b 面板侧：把当前 SQL 预填进 Query Console（只预填，不执行）。 -->
          <button id="pvOpenConsole" class="pv-more-item" type="button" role="menuitem"></button>
        </div>
      </span>
    </div>
  </div>
  <!-- Performance suggestions: one 11 px line under the meta row. -->
  <div class="pv-perf" id="pvPerfRow" hidden><span id="pvAdvice"></span></div>
  <!-- Degradation banner: the reference's honesty strip, with the error text's
       Copy on its right — the reference keeps that action on the main row only
       because it has no such strip. -->
  <div class="pv-banner" id="pvBanner" role="status" hidden>
    <span class="pv-banner-text" id="pvBannerText"></span>
    <button id="pvCopyError" class="btn pv-btn-text" type="button" hidden><span data-btnlabel></span></button>
    <button class="pv-banner-close" id="pvBannerClose" type="button"></button>
  </div>
  <div class="pv-cols">
    <div class="pv-params">
      <div class="pv-scroll">
        <!-- Preset fold (the reference's HideableTitledPanel): collapsed by
             default. B-41: the schemes live in the plugin storage (the host's
             presets push carries them), so the controls are live: 套用 (the
             select), 重命名 / 删除 (the two mini buttons), 保存当前值 under the
             name in the box, and 绑定到当前方法. -->
        <details class="pv-preset" id="pvPresetBlock">
          <summary id="pvPresetSummary"></summary>
          <div class="pv-preset-row">
            <select id="pvPresetSelect" class="pv-select"><option id="pvPresetDefault"></option></select>
            <button id="pvPresetManage" class="pv-mini" type="button"><span data-btnlabel></span></button>
            <button id="pvPresetDelete" class="pv-mini" type="button"><span data-btnlabel></span></button>
          </div>
          <div class="pv-preset-row">
            <input id="pvPresetName" class="pv-select" type="text" autocomplete="off" spellcheck="false">
            <button id="pvPresetSave" class="pv-mini" type="button"><span data-btnlabel></span></button>
          </div>
          <label class="pv-preset-bind" id="pvPresetBindWrap">
            <input type="checkbox" id="pvPresetBind">
            <span id="pvPresetBindLabel"></span>
          </label>
        </details>
        <!-- Dynamic conditions (C07): one checkbox per "if" / "when" node.
             B-57: the header carries a 含固定 scope checkbox, built only when
             the list has both a fixed condition and a switchable one. -->
        <div class="pv-section" id="pvConditions" hidden>
          <div class="pv-section-head">
            <span class="pv-section-title" id="pvConditionsTitle"></span>
            <label class="pv-cond-scope" id="pvFixedScopeWrap" hidden>
              <input type="checkbox" class="pv-cond-box" id="pvFixedScope">
              <span id="pvFixedScopeLabel"></span>
            </label>
            <span class="pv-section-actions">
              <button id="pvConditionsAll" class="pv-mini" type="button"><span data-btnlabel></span></button>
              <button id="pvConditionsClear" class="pv-mini" type="button"><span data-btnlabel></span></button>
            </span>
          </div>
          <div id="pvConditionsList"></div>
          <div class="hint" id="pvConditionsHint"></div>
        </div>
        <div class="pv-section" id="pvParamsSection">
          <!-- "参数" header appears only when a condition section precedes it,
               exactly as the reference's sectionHeaderRow does. -->
          <div class="pv-section-head" id="pvParamsHead" hidden>
            <span class="pv-section-title" id="pvParamsTitle"></span>
          </div>
          <!-- B-44: 批量 INSERT 的列勾选（原版 SqlPreviewPanelParamPanel:735）。
               只在渲染是一条可勾选列的批量 INSERT 时出现，列名表来自宿主。 -->
          <div class="pv-batch" id="pvBatchCols" hidden></div>
          <div id="pvParamsList"></div>
        </div>
        <div class="hint" id="pvParamsHint"></div>
      </div>
    </div>
    <!-- Draggable split between the parameter column and the SQL editor, the
         reference's horizontal OnePixelSplitter (default 0.3). -->
    <div class="pv-hsplitter" id="pvHSplitter" role="separator"
         aria-orientation="vertical" tabindex="0"></div>
    <div class="pv-sqlside">
      <!-- Conditional tabs: SQL always; 原文 for a render whose source differs
           (mapper XML / HQL); 列信息 when the render carried columns. With only
           SQL the strip hides, as in the reference. -->
      <div class="pv-tabs" id="pvTabs" role="tablist" hidden>
        <button class="pv-tab" type="button" role="tab" data-pvtab="sql" aria-selected="true"></button>
        <button class="pv-tab" type="button" role="tab" data-pvtab="raw" aria-selected="false"></button>
        <button class="pv-tab" type="button" role="tab" data-pvtab="columns" aria-selected="false"></button>
        <!-- B-62: 执行计划页签。只在宿主推下 plan 时出现（有树 → 画树；不可用 → 画
             原因与下一步）。 -->
        <button class="pv-tab" type="button" role="tab" data-pvtab="plan" aria-selected="false"></button>
      </div>
      <div class="pv-code" id="pvCode">
        <div class="pv-gutter" id="pvGutter" aria-hidden="true" hidden></div>
        <pre class="pv-tabbody" id="pvTabBody" role="tabpanel"></pre>
      </div>
    </div>
  </div>
  <!-- Status line, plus the fixed action rows. The reference's standalone tab
       ends with two text buttons (执行 SQL / 复制 SQL, copy is the primary one)
       and the status line below them; the dialog carries its own four-button
       row instead, so exactly one of the two rows is visible per shell. -->
  <div class="pv-footer" id="pvFooter" hidden>
    <span class="pv-tab-actions" id="pvTabActions" hidden>
      <button id="pvTabExecute" class="btn" type="button" disabled><span data-btnlabel></span></button>
      <button id="pvCopy" class="btn pv-primary" type="button"><span data-btnlabel></span></button>
    </span>
    <span class="pv-footer-status">
      <span id="pvStatus" class="muted"></span>
      <span class="pv-dialog-actions" id="pvDialogActions" hidden>
        <button id="pvExecute" class="btn" type="button" disabled><span data-btnlabel></span></button>
        <button id="pvCopySql" class="btn" type="button"><span data-btnlabel></span></button>
        <button id="pvCopyClose" class="btn pv-primary" type="button"><span data-btnlabel></span></button>
        <button id="pvCancel" class="btn" type="button"><span data-btnlabel></span></button>
      </span>
    </span>
  </div>
  <!-- B-43: 多值粘贴对话框（原版 MultiValuePasteDialog 的显式命令）。值框尾的列表
       图标打开它：初值是那个框的当前文本（不读系统剪贴板），逐行 / 逗号分隔粘贴，
       去空、可去重，底部实时回显项数，确认后按单行形态回填。 -->
  <div class="pv-multi" id="pvMulti" hidden>
    <div class="pv-multi-box" id="pvMultiBox" role="dialog" aria-modal="true">
      <div class="pv-multi-title" id="pvMultiTitle"></div>
      <div class="pv-multi-hint" id="pvMultiHint"></div>
      <textarea id="pvMultiText" class="pv-multi-text" spellcheck="false"></textarea>
      <label class="pv-multi-dedup">
        <input type="checkbox" id="pvMultiDedup">
        <span id="pvMultiDedupLabel"></span>
      </label>
      <div class="pv-multi-foot">
        <span class="pv-multi-count" id="pvMultiCount"></span>
        <span class="pv-multi-actions">
          <button id="pvMultiCancel" class="pv-mini" type="button"><span data-btnlabel></span></button>
          <button id="pvMultiOk" class="pv-mini pv-primary" type="button"><span data-btnlabel></span></button>
        </span>
      </div>
    </div>
  </div>
  <!-- B-45: 分享对话框（原版 ShareDialog）—— 四档格式（Markdown 代码块 / Markdown
       表格 / 可执行 SQL / HTML）+ 附诊断信息。文本由宿主生成并一次性推下来；复制
       走宿主的剪贴板，HTML 走 window.openidea.saveFile 落盘。 -->
  <div class="pv-share" id="pvShareDlg" hidden>
    <div class="pv-share-box" id="pvShareBox" role="dialog" aria-modal="true">
      <div class="pv-share-title" id="pvShareTitle"></div>
      <div class="pv-share-row">
        <select id="pvShareFormat" class="pv-select">
          <option id="pvShareFmtMd" value="markdown"></option>
          <option id="pvShareFmtTable" value="table"></option>
          <option id="pvShareFmtSql" value="sql"></option>
          <option id="pvShareFmtHtml" value="html"></option>
        </select>
        <label class="pv-share-diag">
          <input type="checkbox" id="pvShareDiag">
          <span id="pvShareDiagLabel"></span>
        </label>
      </div>
      <textarea id="pvShareText" class="pv-share-text" readonly spellcheck="false"></textarea>
      <div class="pv-share-foot">
        <span class="pv-share-hint" id="pvShareHint"></span>
        <span class="pv-share-actions">
          <button id="pvShareSave" class="pv-mini" type="button" hidden><span data-btnlabel></span></button>
          <button id="pvShareClose" class="pv-mini" type="button"><span data-btnlabel></span></button>
          <button id="pvShareCopy" class="pv-mini pv-primary" type="button"><span data-btnlabel></span></button>
        </span>
      </div>
    </div>
  </div>
  <!-- B-60: 回滚计划弹框。走 core::gen::rollback_plan（与 rollback-plan 命令同一
       个函数），只出计划、不执行；缺表 / 主键信息时说明为什么不给计划。 -->
  <div class="pv-rollback" id="pvRollbackDlg" hidden>
    <div class="pv-rollback-box" id="pvRollbackBox" role="dialog" aria-modal="true">
      <div class="pv-rollback-title" id="pvRollbackTitle"></div>
      <div class="pv-rollback-note" id="pvRollbackNote"></div>
      <textarea id="pvRollbackText" class="pv-rollback-text" readonly spellcheck="false"></textarea>
      <div class="pv-rollback-foot">
        <span class="pv-rollback-hint" id="pvRollbackHint"></span>
        <span class="pv-rollback-actions">
          <button id="pvRollbackClose" class="pv-mini" type="button"><span data-btnlabel></span></button>
          <button id="pvRollbackCopy" class="pv-mini pv-primary" type="button"><span data-btnlabel></span></button>
        </span>
      </div>
    </div>
  </div>
  <!-- T-对齐原版（2026-12-24）：调用栈悬停弹层（原版 StackFrameHover）——标题带线程名、
       逐帧列出、点帧跳源码（回日志面板的 jump-frame）、底部复制调用栈全文。 -->
  <div class="pv-stackcard" id="pvStackCard" hidden>
    <div class="pv-stackhead" id="pvStackTitle"></div>
    <div class="pv-stackframes" id="pvStackFrames"></div>
    <div class="pv-stackfoot">
      <button class="pv-stackcopy" id="pvStackCopy" type="button"><span data-btnlabel></span></button>
    </div>
  </div>
</div>`;

/* ---- Text this module owns ------------------------------------------
 *
 * The host localises every label it knows (`tabs.preview.labels`). Lane R-E put
 * the sentences the panel reports in — the degradation strip's count and copy
 * tiers, the "incl. fixed" scope, the multi-value dialog, the share dialog, the
 * plan tab and the Query Console entry — into the host's text table too, and
 * `L(key)` reads them from `labels` first: the host owns the text, this table is
 * the fallback for a host older than that table. The labels this page still
 * introduces (the reference's toolbar entries, the "more" actions, the dialog
 * row and the parameter-panel chrome) stay here in both languages, so the page
 * reads correctly and never hard-codes one language. `pickLang` follows the
 * host: a localised label containing CJK means the IDE is running in Chinese.
 */
const PV_TEXT = {
  zh: {
    dialect: '方言:',
    kind: '类型:',
    table: '表:',
    // The meta row's provenance cell: a log row's `类名#方法`. The reference's
    // 来源 means the source *language* (`HQL（已转换）`); this build has no such
    // field, so the cell reports what it can actually know — where the
    // statement came from — and stays away for an editor render, whose path
    // tells the reader nothing they cannot see.
    origin: '出处:',
    // T-对齐原版（2026-12-24）：预览页调用栈（meta 行内联摘要 + 悬停弹层）。
    stackDigest: '调用栈:',
    stackTitle: '调用栈',
    stackTitleWithThread: '调用栈（线程：{0}）',
    stackCopy: '复制调用栈全文',
    stackCopied: '已复制调用栈',
    kindSql: 'SQL',
    kindXml: 'Mapper XML',
    kindWrapper: 'Wrapper',
    stmtType: '语句: {0}',
    copyError: '复制错误信息',
    copyErrorEmpty: '本次渲染没有可复制的错误信息',
    copyErrorCopied: '错误信息已复制',
    // B-55 / B-56: the strip's 共 N 条 lead and the advice-tier copy label.
    copyDiagnostics: '复制诊断信息',
    copyWarnings: '复制警示',
    warningCount: '共 {0} 条',
    explain: '执行计划',
    refresh: '刷新',
    compact: '压缩',
    multiline: '多行',
    keywordWrap: '关键字换行',
    vertical: '竖向排列',
    moreRollback: '回滚 SQL',
    moreSwitchDataSource: '切换数据源',
    moreImportParams: '导入参数',
    moreDiff: '差异对比',
    moreShare: '分享',
    morePortableExport: '导出可移植 SQL',
    moreReplayExport: '导出回放脚本',
    moreAiContext: '复制为 AI 上下文',
    moreAiContextIds: '复制为 AI 上下文（含表列名）',
    moreDmlImpact: '预估影响行数',
    switchDataSourceNote: '预览页没有数据源绑定后端，无法切换数据源',
    portableExportNote: '按当前方言导出格式化 SQL 与来源头注释；本构建不做可移植形态标注',
    replayExportNote: '本构建没有执行通道，无法导出回放脚本',
    aiContextNote: '本构建没有脱敏与 AI 上下文通道',
    dmlImpactNote: '预估影响行数需要执行 COUNT 查询；本插件从不执行 SQL',
    explainNote: '把执行计划报告（只读校验、引擎探测、计划还缺什么）写入 Output；本构建未配置连接，因此不会取回计划',
    // D-23b：执行 SQL 恒不可行；这条提示指向真正的入口（Query Console 预填）。
    executeNote: '本插件从不执行用户 SQL；用「在 Query Console 打开」把当前 SQL 预填进控制台（仍不执行）',
    openConsole: '在 Query Console 打开',
    openConsoleNote: '把当前 SQL 预填进 IDE 的 Query Console，只预填、不执行（没有数据源绑定时改为复制到剪贴板）',
    preset: '预设:',
    presetDefault: '默认预设',
    presetManage: '重命名',
    presetManageNote: '把选中的方案改成下面输入框里的名字',
    // B-41 / B-42: 命名方案与参数历史（方案落在插件 storage，页面只画宿主的推送）。
    presetNone: '（未选择方案）',
    presetDelete: '删除',
    presetDeleteNote: '删除选中的方案（已绑定的方法不再自动带出）',
    presetSave: '保存当前值',
    presetSaveNote: '把当前参数值存成方案；同名方案会被覆盖',
    presetName: '方案名，如「按用户查列表」',
    presetBind: '绑定到当前方法',
    presetBindNote: '绑定后，打开这个方法时自动带出方案里的参数值',
    presetBound: '已绑定',
    presetApplyNote: '选中即套用该方案的参数值',
    presetEmpty: '还没有方案：填个名字，点「保存当前值」',
    presetHistoryNote: '最近用过的值（下拉里选）',
    // B-43 / B-44: 多值对话框与批量 INSERT 的列勾选。
    multiOpen: '粘贴多个值…',
    multiOpenNote: '粘贴多个值到这一格（逐行或逗号分隔，可去重）',
    multiTitlePaste: '粘贴多个值',
    multiTitleEdit: '编辑多个值',
    multiHint: '一行一个值，或用逗号分隔；整段 IN (\'a\',\'b\') 会自动剥掉外壳',
    multiDedup: '去重',
    multiCount: '已识别 {0} 项',
    multiOk: '确定',
    multiCancel: '取消',
    batchTitle: '批量 INSERT 的列',
    batchNote: '取消勾选的列会从列名表与每一条 VALUES 里一起去掉；至少保留一列',
    batchEmpty: '至少保留一列',
    // B-60 / B-62: 执行计划页签与回滚计划弹框。
    tabPlan: '执行计划',
    planUnavailable: '计划不可用',
    planNextConnect: '下一步：连接数据源（本插件不持有连接，可用 sqlv_explain 并给出连接参数）',
    rollback: '回滚 SQL',
    rollbackNote: '按主键生成回滚计划（只读，不执行）；需要实体 wrapper 链',
    rollbackTitle: '回滚计划',
    rollbackEmpty: '回滚计划需要表与主键信息：当前预览不来自实体 wrapper 链，无法生成（不猜表名）',
    rollbackSnapshot: '执行前先跑这条，抓取旧值：',
    rollbackBeforeImage: '回滚前值列：',
    rollbackReadOnly: '只读：本插件不执行 SQL，请复制到数据库控制台执行',
    rollbackCopy: '复制回滚 SQL',
    rollbackClose: '关闭',
    // B-45: 分享对话框的四档格式与「附诊断信息」。
    shareTitle: '分享',
    shareFmtMd: 'Markdown 代码块',
    shareFmtTable: 'Markdown 表格',
    shareFmtSql: '可执行 SQL（含参数）',
    shareFmtHtml: 'HTML（可落盘）',
    shareDiag: '附诊断信息',
    shareDiagNote: '把置信度、方言、警示与性能建议一并附上',
    shareCopy: '复制',
    shareSave: '保存为 HTML…',
    shareClose: '关闭',
    shareHint: '文本由宿主按当前渲染生成；复制走剪贴板，HTML 可落盘',
    conditions: '动态条件',
    paramsSection: '参数',
    selectAll: '全选',
    selectNone: '全不选',
    // B-57: the batch scope and the fixed-condition mark.
    fixedScope: '含固定',
    fixedTag: '固定条件',
    fixedConditionNote: '固定条件：没有判断开关，运行时恒参与；「全选 / 全不选」不动它，勾选「含固定」后才一并处理',
    clear: '清除',
    clearNote: '清空全部参数值（不改变分支勾选）',
    paramNumber: '数字，如 42',
    paramTemporal: '日期，如 2026-01-01 12:00:00',
    paramCollection: '[1, 2, 3]',
    paramObject: '{"id": 1}',
    paramsEmpty: '无未解析参数',
    copySql: '复制 SQL',
    execute: '执行 SQL',
    copySqlAndClose: '复制 SQL 并关闭',
    cancel: '取消',
    copyCloseNote: '复制当前 SQL 并关闭预览',
    // The wrapper row's boolean-prefix annotation (the reference's
    // `WrapperFlagOutcome`). The host pushes these; they live here so a page
    // mounted before the host tables catch up still reads correctly.
    flagAlwaysTrue: '恒真',
    flagAlwaysFalse: '恒假',
    flagDefaultTrue: '恒真·缺省',
    flagTooltip: '布尔标志：{0} → {1}',
  },
  en: {
    dialect: 'Dialect:',
    kind: 'Type:',
    table: 'Table:',
    origin: 'Origin:',
    stackDigest: 'Stack:',
    stackTitle: 'Call stack',
    stackTitleWithThread: 'Call stack (thread: {0})',
    stackCopy: 'Copy full call stack',
    stackCopied: 'Call stack copied',
    kindSql: 'SQL',
    kindXml: 'Mapper XML',
    kindWrapper: 'Wrapper',
    stmtType: 'Statement: {0}',
    copyError: 'Copy error',
    copyErrorEmpty: 'This render carries no error text',
    copyErrorCopied: 'Error text copied',
    copyDiagnostics: 'Copy diagnostics',
    copyWarnings: 'Copy warnings',
    warningCount: '{0} items',
    explain: 'Explain',
    refresh: 'Refresh',
    compact: 'Compact',
    multiline: 'Multi-line',
    keywordWrap: 'Keyword wrap',
    vertical: 'Vertical',
    moreRollback: 'Rollback SQL',
    moreSwitchDataSource: 'Switch data source',
    moreImportParams: 'Import parameters',
    moreDiff: 'Compare',
    moreShare: 'Share',
    morePortableExport: 'Export portable SQL',
    moreReplayExport: 'Export replay script',
    moreAiContext: 'Copy as AI context',
    moreAiContextIds: 'Copy as AI context (with table and column names)',
    moreDmlImpact: 'Estimate affected rows',
    switchDataSourceNote: 'The preview has no data-source backend, so it cannot switch sources',
    portableExportNote: 'Exports the formatted SQL with a source header for the current dialect; this build does not annotate portable shapes',
    replayExportNote: 'This build has no execution channel, so no replay script can be produced',
    aiContextNote: 'This build has no redaction or AI-context channel',
    dmlImpactNote: 'Estimating rows needs a COUNT query; this plugin never executes SQL',
    explainNote: 'Runs the explain report (read-only gate, engine probe, what a plan still needs) into the Output channel; this build configures no connection, so no plan is fetched',
    executeNote: 'This plugin never executes user SQL; use Open in Query Console to fill the statement into a console (still not run)',
    openConsole: 'Open in Query Console',
    openConsoleNote: 'Fills the current SQL into the IDE Query Console without running it (falls back to the clipboard when no data source is bound)',
    preset: 'Preset:',
    presetDefault: 'Default preset',
    presetManage: 'Rename',
    presetManageNote: 'Rename the selected scheme to the name in the box below',
    presetNone: '(no scheme selected)',
    presetDelete: 'Delete',
    presetDeleteNote: 'Delete the selected scheme (a bound method stops filling it in)',
    presetSave: 'Save values',
    presetSaveNote: 'Save the current parameter values as a scheme; a scheme of the same name is overwritten',
    presetName: 'Scheme name, e.g. "by user"',
    presetBind: 'Bind to this method',
    presetBindNote: 'Once bound, opening this method fills the scheme\'s values in',
    presetBound: 'bound',
    presetApplyNote: 'Selecting a scheme applies its values',
    presetEmpty: 'No schemes yet: type a name and press Save values',
    presetHistoryNote: 'Recently used values (pick from the drop-down)',
    multiOpen: 'Paste multiple values…',
    multiOpenNote: 'Paste several values into this box (one per line or comma separated, optional de-dupe)',
    multiTitlePaste: 'Paste multiple values',
    multiTitleEdit: 'Edit multiple values',
    multiHint: "One value per line, or comma separated; a whole IN ('a','b') loses its wrapper",
    multiDedup: 'De-duplicate',
    multiCount: '{0} items',
    multiOk: 'OK',
    multiCancel: 'Cancel',
    batchTitle: 'Batch INSERT columns',
    batchNote: 'An unticked column leaves both the column list and every VALUES tuple; keep at least one',
    batchEmpty: 'Keep at least one column',
    tabPlan: 'Plan',
    planUnavailable: 'Plan unavailable',
    planNextConnect: 'next: connect a data source (this plugin holds no connection; call sqlv_explain with connection arguments)',
    rollback: 'Rollback SQL',
    rollbackNote: 'Builds the rollback plan from the primary key (read-only, nothing runs); needs an entity wrapper chain',
    rollbackTitle: 'Rollback plan',
    rollbackEmpty: 'A rollback plan needs the table and its primary key: this render is not an entity wrapper chain, so none is built (no table is guessed)',
    rollbackSnapshot: 'Run this first to capture the before-image:',
    rollbackBeforeImage: 'Before-image columns:',
    rollbackReadOnly: 'Read-only: this plugin runs no SQL — copy it into a database console',
    rollbackCopy: 'Copy rollback SQL',
    rollbackClose: 'Close',
    shareTitle: 'Share',
    shareFmtMd: 'Markdown code block',
    shareFmtTable: 'Markdown table',
    shareFmtSql: 'Executable SQL (with parameters)',
    shareFmtHtml: 'HTML (can be saved)',
    shareDiag: 'Attach diagnostics',
    shareDiagNote: 'Adds the confidence, dialect, warnings and performance advice',
    shareCopy: 'Copy',
    shareSave: 'Save as HTML…',
    shareClose: 'Close',
    shareHint: 'The host builds the text from this render; Copy uses the clipboard, HTML can be saved to a file',
    conditions: 'Dynamic conditions',
    paramsSection: 'Parameters',
    selectAll: 'Select all',
    selectNone: 'Select none',
    fixedScope: 'incl. fixed',
    fixedTag: 'fixed condition',
    fixedConditionNote: 'Fixed condition: it has no switch and always takes part at runtime; Select all / none leaves it alone unless "incl. fixed" is ticked',
    clear: 'Clear',
    clearNote: 'Clear every parameter value (branch switches unchanged)',
    paramNumber: 'Number, e.g. 42',
    paramTemporal: 'Date, e.g. 2026-01-01 12:00:00',
    paramCollection: '[1, 2, 3]',
    paramObject: '{"id": 1}',
    paramsEmpty: 'No unresolved parameter',
    copySql: 'Copy SQL',
    execute: 'Execute SQL',
    copySqlAndClose: 'Copy SQL and close',
    cancel: 'Cancel',
    copyCloseNote: 'Copy the current SQL and close the preview',
    flagAlwaysTrue: 'always true',
    flagAlwaysFalse: 'always false',
    flagDefaultTrue: 'true by default',
    flagTooltip: 'Boolean flag: {0} → {1}',
  },
};

const PV_PLACEHOLDER_KEYS = {
  number: 'paramNumber',
  temporal: 'paramTemporal',
  collection: 'paramCollection',
  object: 'paramObject',
};

/** Text buttons carry an inline icon; only the label span is replaced so the
 * icon survives every state push (same rule as the panel page's `setText`). */
function setText(node, text) {
  if (!node) { return; }
  const value = text == null ? '' : text;
  const label = node.querySelector('[data-btnlabel]');
  if (label) {
    // Icon-only button: the text becomes the tooltip / accessible name.
    label.textContent = value;
    node.title = value;
    node.setAttribute('aria-label', value);
  } else {
    node.textContent = value;
  }
}

/** The page's own channel to the host, for a mount point that passes none. */
function defaultPost(message) {
  if (window.openidea && window.openidea.postMessage) {
    window.openidea.postMessage(JSON.stringify(message));
  }
}

const PV_LABEL_KEYS = {
  pvResolve: 'resolve', pvFormat: 'format', pvLoadFile: 'loadFile',
  pvClear: 'clear', pvOpenDialog: 'openDialog', pvClose: 'close',
  pvCopy: 'copySql',
  pvFormatPreview: 'format', pvExplain: 'explain',
  pvRefresh: 'refresh', pvMore: 'more',
};
const PV_TAB_KEYS = { sql: 'tabSql', raw: 'tabRaw', columns: 'tabColumns', plan: 'tabPlan' };
const PV_TAB_ORDER = ['sql', 'raw', 'columns', 'plan'];
const PV_MODES = ['normal', 'formatted', 'keyword_wrap', 'vertical'];
/* Above this length the colouring is skipped: one span per token on a huge
   statement costs more than the colour is worth, and the panel must stay
   responsive (the input accepts up to 100,000 characters). */
const PV_HIGHLIGHT_MAX_CHARS = 20000;

/* ---- Display-only SQL shaping (lane L45) --------------------------------
 *
 * Both helpers take the SQL the preview shows and return the text to paint.
 * They never run on the model: the executable SQL the host holds, the Copy /
 * Export paths and the formatted tab are untouched — these switches are
 * presentation, nothing else. Called on every render, so they stay linear and
 * allocate little.
 */

/* The top-level keywords the wrap breaks before. Longest-first so `GROUP BY`
   and `ORDER BY` win over a bare `GROUP` / `ORDER`, and `LEFT JOIN` style
   two-word joins are covered by the trailing JOIN entry. */
const PV_WRAP_KEYWORDS = [
  'LEFT OUTER JOIN', 'RIGHT OUTER JOIN', 'FULL OUTER JOIN',
  'LEFT JOIN', 'RIGHT JOIN', 'FULL JOIN', 'INNER JOIN', 'CROSS JOIN',
  'UNION ALL', 'GROUP BY', 'ORDER BY',
  'SELECT', 'FROM', 'WHERE', 'HAVING', 'LIMIT', 'OFFSET', 'JOIN', 'ON',
  'AND', 'OR', 'UNION', 'INSERT INTO', 'INSERT', 'UPDATE', 'DELETE FROM',
  'DELETE', 'VALUES', 'SET', 'WITH',
];

/* Characters that end a string / quoted identifier / comment; the scanner
   below never breaks inside one. */
function isQuote(ch) { return ch === '\'' || ch === '"' || ch === '`'; }

function isWordStart(ch) { return /[A-Za-z_]/.test(ch); }
function isWordChar(ch) { return /[A-Za-z0-9_$]/.test(ch); }

/**
 * Walks `text` and hands each plain (unquoted, uncommented) character to
 * `visit`; quoted spans, line comments and block comments arrive as one opaque
 * chunk so no rule can fire inside them. Shared by the display shapers.
 */
function walkSql(text, visit) {
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (isQuote(ch)) {
      let j = i + 1;
      while (j < text.length) {
        if (text[j] === ch) {
          if (text[j + 1] === ch) { j += 2; continue; } // doubled-quote escape
          break;
        }
        j += 1;
      }
      const stop = Math.min(j + 1, text.length);
      visit(text.slice(i, stop), i, stop, 'opaque');
      i = stop;
      continue;
    }
    if (ch === '-' && text[i + 1] === '-') {
      const end = text.indexOf('\n', i);
      const stop = end < 0 ? text.length : end + 1;
      visit(text.slice(i, stop), i, stop, 'opaque');
      i = stop;
      continue;
    }
    if (ch === '/' && text[i + 1] === '*') {
      const end = text.indexOf('*/', i + 2);
      const stop = end < 0 ? text.length : end + 2;
      visit(text.slice(i, stop), i, stop, 'opaque');
      i = stop;
      continue;
    }
    visit(ch, i, i + 1, 'plain');
    i += 1;
  }
}

/**
 * Breaks the SQL before each top-level keyword and returns the display text.
 *
 * Only whitespace is inserted at those points: no token is dropped, renamed or
 * reordered, and text inside string literals, quoted identifiers and comments
 * is left alone. Pure: same input, same output, no state.
 */
export function wrapKeywords(sql) {
  const text = String(sql == null ? '' : sql);
  if (!text) { return text; }
  const upper = text.toUpperCase();
  const breaks = [];
  let seenToken = false;
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (isQuote(ch) || (ch === '-' && text[i + 1] === '-')
        || (ch === '/' && text[i + 1] === '*')) {
      // One opaque chunk (string, identifier, comment): never break in it.
      let stop;
      if (isQuote(ch)) {
        let j = i + 1;
        while (j < text.length) {
          if (text[j] === ch) {
            if (text[j + 1] === ch) { j += 2; continue; }
            break;
          }
          j += 1;
        }
        stop = Math.min(j + 1, text.length);
      } else if (ch === '-') {
        const end = text.indexOf('\n', i);
        stop = end < 0 ? text.length : end + 1;
      } else {
        const end = text.indexOf('*/', i + 2);
        stop = end < 0 ? text.length : end + 2;
      }
      seenToken = true;
      i = stop;
      continue;
    }
    if (isWordStart(ch)) {
      let matched = null;
      // Longest-first: the list is ordered that way, so the first hit wins.
      for (let k = 0; k < PV_WRAP_KEYWORDS.length; k++) {
        const keyword = PV_WRAP_KEYWORDS[k];
        if (!upper.startsWith(keyword, i)) { continue; }
        const after = i + keyword.length;
        // `SELECTED` must not match `SELECT`: a word character right after the
        // keyword means this is a longer identifier.
        if (after < text.length && isWordChar(text[after])) { continue; }
        matched = after;
        break;
      }
      if (matched !== null) {
        if (seenToken) { breaks.push(i); }
        seenToken = true;
        i = matched;
        continue;
      }
      // An ordinary word: skip it whole, so a keyword inside it never matches.
      let j = i;
      while (j < text.length && isWordChar(text[j])) { j += 1; }
      seenToken = true;
      i = j;
      continue;
    }
    if (!/\s/.test(ch)) { seenToken = true; }
    i += 1;
  }
  if (breaks.length === 0) { return text; }
  let out = '';
  let cursor = 0;
  for (let index = 0; index < breaks.length; index++) {
    const at = breaks[index];
    // Collapse the whitespace already before the keyword into one newline, so
    // a wrapped line does not keep the original indentation.
    let start = at;
    while (start > cursor && /\s/.test(text[start - 1])) { start -= 1; }
    out += text.slice(cursor, start);
    if (out.length > 0 && out[out.length - 1] !== '\n') { out += '\n'; }
    cursor = at;
  }
  out += text.slice(cursor);
  return out;
}

/**
 * Puts each top-level comma-separated item on its own line.
 *
 * Commas inside parentheses (function arguments, `IN (…)`, subqueries) and
 * inside strings / comments stay put: only the commas at depth 0 break the
 * line, which is the "one item per line" reading of a SELECT list. Pure.
 */
export function verticalItems(sql) {
  const text = String(sql == null ? '' : sql);
  if (!text) { return text; }
  let out = '';
  let depth = 0;
  let pendingSkip = 0;
  walkSql(text, function (chunk, start, stop, kind) {
    if (kind === 'opaque') { out += chunk; return; }
    const ch = chunk;
    if (ch === '(') { depth += 1; out += ch; return; }
    if (ch === ')') { depth = Math.max(0, depth - 1); out += ch; return; }
    if (ch === ',' && depth === 0) {
      out += ',\n';
      // Drop the indentation that used to follow the comma.
      pendingSkip = 1;
      return;
    }
    if (pendingSkip && (ch === ' ' || ch === '\t')) { return; }
    pendingSkip = 0;
    out += ch;
  });
  return out;
}

/**
 * The text the SQL tab paints: the chosen display shaping plus the compact
 * switch. `options` is `{ mode, compact }`; `normal` with compact off returns
 * the input unchanged. Pure.
 */
export function shapeForDisplay(sql, options) {
  const opts = options || {};
  let text = String(sql == null ? '' : sql);
  if (opts.mode === 'keyword_wrap') { text = wrapKeywords(text); }
  if (opts.mode === 'vertical') { text = verticalItems(text); }
  if (opts.compact) { text = compactSql(text); }
  return text;
}

/**
 * Collapses runs of whitespace to one space, except inside quoted spans and
 * comments and never across a line-comment terminator (dropping that newline
 * would swallow the statement that follows into the comment). Pure.
 */
export function compactSql(sql) {
  const text = String(sql == null ? '' : sql);
  if (!text) { return text; }
  let out = '';
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (isQuote(ch)) {
      let j = i + 1;
      while (j < text.length) {
        if (text[j] === ch) {
          if (text[j + 1] === ch) { j += 2; continue; }
          break;
        }
        j += 1;
      }
      const stop = Math.min(j + 1, text.length);
      out += text.slice(i, stop);
      i = stop;
      continue;
    }
    if (ch === '-' && text[i + 1] === '-') {
      const end = text.indexOf('\n', i);
      const stop = end < 0 ? text.length : end + 1;
      // Keep the terminating newline; the next line is not a comment.
      out += text.slice(i, stop);
      i = stop;
      continue;
    }
    if (ch === '/' && text[i + 1] === '*') {
      const end = text.indexOf('*/', i + 2);
      const stop = end < 0 ? text.length : end + 2;
      out += text.slice(i, stop);
      i = stop;
      continue;
    }
    if (/\s/.test(ch)) {
      let j = i + 1;
      while (j < text.length && /\s/.test(text[j])
             && !(text[j] === '-' && text[j + 1] === '-')) { j += 1; }
      out += ' ';
      i = j;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out.trim();
}

/**
 * Builds the workbench inside `root`.
 *
 * `deps.post(message)` sends one op to the host (the panel page passes its own,
 * which owns the page's single `openidea` handle); `deps.labels` seeds the copy
 * before the first state push (a standalone page then is not blank while it
 * waits).
 */
export function mountPreview(root, deps) {
  if (!root) { throw new Error('mountPreview: a root element is required'); }
  deps = deps || {};
  const doc = root.ownerDocument || document;
  const post = typeof deps.post === 'function' ? deps.post : defaultPost;
  // Lane L48: only a plugin dialog's page gets `openidea.dialog` (API 1.18).
  // Everything that closes the dialog is behind this one check, so the same
  // module mounted in the log panel's fifth tab binds nothing and throws
  // nothing — there is no element or listener that depends on a missing host.
  const dialogBridge =
    (typeof window !== 'undefined' && window.openidea && window.openidea.dialog)
      ? window.openidea.dialog
      : null;

  // The tab is a flex child of the panel page, exactly as before; the class
  // carries the workbench's own CSS (web/preview.css) instead of the id.
  if (!root.classList.contains('pv-root')) { root.classList.add('pv-root'); }
  // The dialog hides the input half and shows the fixed bottom action row;
  // the tab does the opposite. One class drives both, so no element is created
  // conditionally.
  root.classList.toggle('pv-dialog-mode', !!dialogBridge);
  const parsed = new DOMParser().parseFromString(TEMPLATE, 'text/html');
  // The template has three top-level children (input half, splitter, preview
  // half): import all of them, in order, or the splitter and the whole result
  // pane would be dropped.
  const staged = doc.createDocumentFragment();
  while (parsed.body.firstChild) {
    staged.appendChild(doc.importNode(parsed.body.firstChild, true));
    parsed.body.removeChild(parsed.body.firstChild);
  }
  root.appendChild(staged);
  // The token classes' colours are the host's semantic variables; the shared
  // module injects the stylesheet once per document.
  installStyles(doc);

  const preview = {
    model: {}, labels: {}, dialect: {}, tab: 'sql', mode: 'normal',
    compact: false,
    // B-41 / B-42: the host's `presets` block — the named schemes, the method
    // key of the render on screen and the parameter history.
    presets: { items: [], history: {}, methodKey: '', max: 0 },
    // B-45: the share dialog's text, as the host last sent it.
    share: null,
    // B-62 / B-60: the plan view and the rollback plan, as the host sent them.
    plan: null,
    rollback: null,
    // The display state in the host's shape: the mode (`normal` / `formatted`
    // / `keyword_wrap` / `vertical`) and the compact switch. It rides every
    // push so a remount restores what the reader chose.
    display: { mode: 'normal', compact: false },
  };
  if (deps.labels) { preview.labels = deps.labels; }
  let pvLang = 'zh';
  // A push that changes none of the painted text must not re-render (the
  // reader keeps their scroll position).
  let pvSig = null;
  // Params (lane L27): signature of the parameter list (so an unrelated push
  // does not clobber what the user typed) and whether a clipboard read was
  // refused (the capability gates navigator.clipboard in a web view).
  let pvParamsSig = null;
  // C07: the condition list's id signature, so a push with the same nodes only
  // syncs the checkboxes instead of rebuilding the list under the cursor.
  let pvConditionsSig = null;
  let clipboardMissing = false;
  // What the meta row's four optional segments would show (W43):
  // `applyNarrowLayout` owns whether each of them is drawn at all, so its
  // decision cannot rest on the DOM it just changed.
  let pvKindText = '';
  let pvTableText = '';
  let pvSourceText = '';
  let pvHasConfidence = false;
  // Degradation banner (L35b): the reasons the reader dismissed. A later render
  // with different reasons shows the strip again.
  let pvBannerDismissed = null;

  /** One node of this workbench, by id. */
  function node(id) { return root.querySelector('#' + id); }

  /** The module-owned text, in the host's language.
   *
   *  Lane R-E put this page's sentences into the host's text table, and the host
   *  ships them in `tabs.preview.labels` under the same names this table uses.
   *  The label wins when it is there — one sentence, one owner — and `PV_TEXT`
   *  stays the fallback for a host from before that table existed, so the page
   *  never reads a raw key.
   */
  function L(key) {
    const hosted = (preview.labels || {})[key];
    if (hosted) { return hosted; }
    const table = PV_TEXT[pvLang] || PV_TEXT.zh;
    return table[key] != null ? table[key] : (PV_TEXT.zh[key] || key);
  }

  function tabs() { return preview.model.tabs || {}; }
  function tabButtons() { return root.querySelectorAll('.pv-tab'); }
  function paramInputs() { return root.querySelectorAll('.pv-param-input'); }

  function signature() {
    const m = preview.model || {};
    const t = tabs();
    const l = preview.labels || {};
    return [
      m.sql, m.reason, m.notes, m.confidence, (m.params || []).join(','),
      m.advice, m.source, m.kind,
      t.formatted, t.raw, t.columns, preview.tab, preview.mode,
      preview.compact ? 'c' : '',
      l.empty, l.columnsEmpty, l.reasonTitle, l.noteTitle, pvLang,
    ].join('\u0001');
  }

  function inputText() {
    const editor = node('pvInput');
    return editor ? editor.value : '';
  }

  /** The input hint is guidance for an empty box: once there is text it goes
   *  away (the reference hides its `inputHintLabel` on the same condition). */
  function applyInputHint() {
    const hint = node('pvInputHint');
    const editor = node('pvInput');
    if (!hint || !editor) { return; }
    hint.hidden = editor.value.trim() !== '';
  }

  /** The footer is the status line plus the dialog's action row; with an empty
   *  status and no dialog row it takes no height at all. */
  function updateFooter() {
    const actions = node('pvDialogActions');
    const tabActions = node('pvTabActions');
    const footer = node('pvFooter');
    if (actions) { actions.hidden = !dialogBridge; }
    if (tabActions) { tabActions.hidden = !!dialogBridge; }
    if (footer) {
      // Both mounts keep the row: the tab carries Execute / Copy (the
      // reference's two plain buttons), the dialog its four. It never
      // collapses, so the status line below has a home.
      footer.hidden = false;
    }
  }

  /** Paints one SQL text as coloured runs. The token texts are the exact input,
   *  so selecting or copying the rendered page yields the SQL. The shared
   *  lexer is the log list's own (`sql-highlight.js`); past the limit the text
   *  stays plain so a huge statement never builds thousands of nodes. */
  function paintSql(body, text, highlight) {
    if (!highlight) {
      body.textContent = text;
      return;
    }
    highlightInto(body, text, PV_HIGHLIGHT_MAX_CHARS);
  }

  /** Line numbers, one per painted *logical* line. B-53: the SQL pane
   *  soft-wraps long lines, but the gutter still counts `\n` — a wrapped
   *  line keeps the one number of the statement line it belongs to. */
  function paintGutter(text) {
    const gutter = node('pvGutter');
    if (!gutter) { return; }
    gutter.hidden = !text;
    const lines = text ? text.split('\n') : [];
    let out = '';
    for (let i = 0; i < lines.length; i++) {
      out += (i > 0 ? '\n' : '') + String(i + 1);
    }
    gutter.textContent = out;
  }

  /** The diagnostics a render carries, one `-- <title>` block each, in a fixed
   *  order: the notes first (the render happened — this is how final it is),
   *  then the reasons (what it could not render). An empty list prints
   *  nothing, so a render with neither gains no heading at all. */
  function diagnosticBlocks(m, labels) {
    const blocks = [
      [labels.noteTitle || '', m.notes || ''],
      [labels.reasonTitle || '', m.reason || ''],
    ];
    const out = [];
    for (let i = 0; i < blocks.length; i++) {
      const title = blocks[i][0];
      const body = blocks[i][1];
      if (!body) { continue; }
      // `render-xml` prints its reasons as SQL comments; the page does the same
      // so the text stays copyable and the highlighter keeps it grey.
      let block = '-- ' + title;
      const lines = body.split('\n');
      for (let line = 0; line < lines.length; line++) {
        block += '\n-- ' + lines[line];
      }
      out.push(block);
    }
    return out;
  }

  function renderTab() {
    const body = node('pvTabBody');
    if (!body) { return; }
    const m = preview.model || {};
    const labels = preview.labels || {};
    let text = '';
    let placeholder = false;
    if (preview.tab === 'sql') {
      if (!m.sql) {
        // An unresolved render has no statement: the reasons (and any note the
        // renderer attached before it gave up) are the whole tab.
        text = diagnosticBlocks(m, labels).join('\n\n');
        if (!text) {
          text = labels.empty || '';
          placeholder = true;
        }
      } else {
        const source = tabs();
        text = preview.display.mode === 'formatted'
          ? (source.formatted || source.sql || '')
          : (source.sql || '');
        text = shapeForDisplay(text, preview.display);
        const blocks = diagnosticBlocks(m, labels);
        if (blocks.length) {
          // A `partial` render keeps its SQL and explains itself below it: the
          // notes say how final it is, the reasons say what is missing.
          text += '\n\n' + blocks.join('\n\n');
        }
      }
    } else if (preview.tab === 'plan') {
      // B-62: the plan tree, one indented line per node; unavailable says why
      // and what the next step is, never an empty box.
      text = planText();
      placeholder = !text;
    } else if (preview.tab === 'raw') {
      text = tabs().raw || '';
      placeholder = !text;
    } else {
      text = tabs().columns || '';
      if (!text) {
        text = labels.columnsEmpty || '';
        placeholder = true;
      }
    }
    body.className = placeholder ? 'pv-tabbody pv-placeholder' : 'pv-tabbody';
    // B-53: the pane the body paints, so the stylesheet can soft-wrap the SQL
    // tab alone (原文 / 列信息 stay verbatim). The gutter still numbers
    // logical lines, so a wrapped line keeps its own number.
    body.setAttribute('data-pvpane', preview.tab);
    // Only the SQL tab of a real render is coloured: 原文 / 列信息 stay verbatim,
    // and a placeholder or an unresolved reason is plain prose.
    const highlight = preview.tab === 'sql' && !!m.sql && !placeholder;
    paintSql(body, text, highlight);
    paintGutter(placeholder ? '' : text);
    body.scrollTop = 0;
    pvSig = signature();
  }

  function selectTab(key) {
    if (PV_TAB_ORDER.indexOf(key) < 0) { return; }
    const buttons = tabButtons();
    let available = false;
    for (let i = 0; i < buttons.length; i++) {
      const tab = buttons[i].getAttribute('data-pvtab');
      if (tab === key && !buttons[i].hidden) { available = true; }
    }
    preview.tab = available ? key : 'sql';
    for (let i = 0; i < buttons.length; i++) {
      const on = buttons[i].getAttribute('data-pvtab') === preview.tab;
      buttons[i].setAttribute('aria-selected', on ? 'true' : 'false');
    }
    renderTab();
  }

  // Compact / multi-line (the reference's `modeButton`): the button names the
  // mode a click switches to.
  function updateCompactControl() {
    const button = node('pvMode');
    if (!button) { return; }
    setText(button, preview.compact ? L('multiline') : L('compact'));
    button.setAttribute('aria-pressed', preview.compact ? 'true' : 'false');
    button.classList.toggle('on', preview.compact);
  }

  function toggleCompact() {
    preview.compact = !preview.compact;
    preview.display.compact = preview.compact;
    updateCompactControl();
    renderTab();
    postDisplay();
  }

  // The four display modes (normal / formatted / keyword_wrap / vertical).
  function modeOf(state) {
    return PV_MODES.indexOf(state) >= 0 ? state : 'normal';
  }

  function updateModeControls() {
    const pairs = [
      ['pvFormatPreview', 'formatted'],
      ['pvKeywordWrap', 'keyword_wrap'],
      ['pvVertical', 'vertical'],
    ];
    for (let i = 0; i < pairs.length; i++) {
      const button = node(pairs[i][0]);
      if (!button) { continue; }
      const on = preview.mode === pairs[i][1];
      button.setAttribute('aria-pressed', on ? 'true' : 'false');
      button.classList.toggle('on', on);
    }
  }

  function setMode(mode) {
    preview.mode = modeOf(mode);
    preview.display.mode = preview.mode;
    updateModeControls();
    renderTab();
    postDisplay();
  }

  function postDisplay() {
    post({
      op: 'preview-display',
      mode: preview.mode,
      compact: preview.compact,
      // The pre-mode host keys, kept so a host that only knows the two
      // switches still remembers what the reader chose.
      keywordWrap: preview.mode === 'keyword_wrap',
      vertical: preview.mode === 'vertical',
    });
  }

  // Statement picker (lane L45) -----------------------------------------
  function applyStatementPicker() {
    const wrap = node('pvStatementWrap');
    const select = node('pvStatement');
    if (!wrap || !select) { return; }
    const labels = preview.labels || {};
    const m = preview.model || {};
    const ids = Array.isArray(m.statements) ? m.statements : [];
    setText(node('pvStatementLabel'), labels.statementLabel || '');
    if (ids.length === 0) {
      wrap.hidden = true;
      return;
    }
    wrap.hidden = false;
    // Rebuild only when the option set changed: a push that carries the same
    // list must not reset the reader's focus or emit a change event.
    const current = [];
    for (let i = 0; i < select.options.length; i++) { current.push(select.options[i].value); }
    if (current.join('\u0001') !== ids.join('\u0001')) {
      while (select.firstChild) { select.removeChild(select.firstChild); }
      for (let i = 0; i < ids.length; i++) {
        const option = doc.createElement('option');
        option.value = ids[i];
        option.textContent = ids[i];
        select.appendChild(option);
      }
    }
    const chosen = ids.indexOf(m.statement) >= 0 ? m.statement : ids[0];
    if (select.value !== chosen) { select.value = chosen; }
    select.disabled = ids.length < 2;
    select.title = ids.length < 2
      ? (labels.statementNone || '')
      : (labels.statementNote || '');
  }

  function applyLabels() {
    const labels = preview.labels || {};
    pvLang = pickLang(labels);
    const ids = Object.keys(PV_LABEL_KEYS);
    for (let index = 0; index < ids.length; index++) {
      setText(node(ids[index]), labels[PV_LABEL_KEYS[ids[index]]]);
    }
    // The tab's input toolbar draws text buttons, as the reference does: the
    // label is the caption next to the glyph, not a tooltip-only affordance. The
    // `setText` loop above already wrote it into the `[data-btnlabel]` span (and
    // into title / aria-label), so there is nothing to override here.
    const openDialog = node('pvOpenDialog');
    if (openDialog) {
      // Lane L48: the tab mount can pop the preview out into the dialog; inside
      // the dialog the entry means nothing, so it hides rather than opening
      // itself again.
      openDialog.hidden = !!dialogBridge;
      openDialog.title = labels.openDialogNote || '';
    }
    const closeDialog = node('pvClose');
    if (closeDialog) {
      closeDialog.hidden = true;
      closeDialog.title = labels.dialogNote || '';
    }
    // The nine button labels (the host knows some of them; `PV_TEXT` covers the
    // rest, and the page's own text is the fallback in every case).
    setText(node('pvMode'), preview.compact ? L('multiline') : L('compact'));
    setText(node('pvStmtType'), L('stmtType').replace('{0}', ''));
    setText(node('pvCopyError'), L('copyError'));
    setText(node('pvKeywordWrap'), labels.keywordWrap || L('keywordWrap'));
    setText(node('pvVertical'), labels.vertical || L('vertical'));
    setText(node('pvExplain'), labels.explain || L('explain'));
    setText(node('pvRefresh'), labels.refresh || L('refresh'));
    const explainButton = node('pvExplain');
    if (explainButton) {
      // B-02: the entry is live; only an empty render disables it (see
      // `applyModel`), and its tooltip states what the click actually does.
      explainButton.title = labels.explainNote || L('explainNote');
    }
    const moreButton = node('pvMore');
    if (moreButton) { moreButton.title = labels.moreNote || ''; }
    // Meta labels: this module's own, in the host's language.
    setText(node('pvKindLabel'), L('kind'));
    setText(node('pvTableLabel'), L('table'));
    setText(node('pvSourceLabel'), L('origin'));
    setText(node('pvStackLabel'), L('stackDigest'));
    setText(node('pvStackCopy'), L('stackCopy'));
    // Preset fold.
    setText(node('pvPresetSummary'), L('preset'));
    setText(node('pvPresetDefault'), L('presetDefault'));
    // B-41: the preset fold is live now — the schemes are in the plugin
    // storage, so there is no "no store in this build" note any more. Each
    // control carries what it does; the scheme list itself is painted by
    // `applyPresets` from the host's push.
    const presetSelect = node('pvPresetSelect');
    if (presetSelect) {
      presetSelect.title = L('presetApplyNote');
      presetSelect.setAttribute('aria-label', L('presetApplyNote'));
    }
    setText(node('pvPresetManage'), L('presetManage'));
    const presetManage = node('pvPresetManage');
    if (presetManage) {
      presetManage.title = L('presetManageNote');
      presetManage.setAttribute('aria-label', L('presetManageNote'));
    }
    setText(node('pvPresetDelete'), L('presetDelete'));
    const presetDelete = node('pvPresetDelete');
    if (presetDelete) {
      presetDelete.title = L('presetDeleteNote');
      presetDelete.setAttribute('aria-label', L('presetDeleteNote'));
    }
    setText(node('pvPresetSave'), L('presetSave'));
    const presetSave = node('pvPresetSave');
    if (presetSave) {
      presetSave.title = L('presetSaveNote');
      presetSave.setAttribute('aria-label', L('presetSaveNote'));
    }
    const presetName = node('pvPresetName');
    if (presetName) {
      presetName.placeholder = L('presetName');
      presetName.title = L('presetName');
      presetName.setAttribute('aria-label', L('presetName'));
    }
    setText(node('pvPresetBindLabel'), L('presetBind'));
    const presetBind = node('pvPresetBind');
    if (presetBind) {
      presetBind.title = L('presetBindNote');
      presetBind.setAttribute('aria-label', L('presetBindNote'));
    }
    applyPresets();
    // Condition section.
    setText(node('pvConditionsTitle'), labels.conditions || L('conditions'));
    setText(node('pvConditionsHint'), labels.conditionsHint || '');
    setText(node('pvConditionsClear'), L('clear'));
    const clearButton = node('pvConditionsClear');
    if (clearButton) {
      clearButton.title = L('clearNote');
      clearButton.setAttribute('aria-label', L('clearNote'));
    }
    updateConditionsToggle();
    // Parameter section.
    setText(node('pvParamsTitle'), labels.params || L('paramsSection'));
    setText(node('pvParamsHint'), labels.paramsHint || '');
    // The "more" fold's seven entries (B-01): no dead items, so none of them
    // carries a "why it cannot work" tooltip any more — each label states what
    // the click does.
    const moreItems = [
      // Only rendered below 640 px (see `applyNarrowLayout`): the same action
      // as the toolbar's Explain, folded instead of cropped.
      ['pvMoreExplain', labels.explain || L('explain'), labels.explainNote || L('explainNote')],
      ['pvImportParams', labels.importClipboard || L('moreImportParams'), ''],
      ['pvDiff', labels.diff || L('moreDiff'), labels.diffNote || ''],
      ['pvShare', labels.share || L('moreShare'), labels.shareNote || ''],
      ['pvExport', L('morePortableExport'), L('portableExportNote')],
      ['pvAiContext', labels.aiContext || L('moreAiContext'), labels.aiContextNote || L('aiContextNote')],
      ['pvAiContextIds', labels.aiContextIds || L('moreAiContextIds'), labels.aiContextIdsNote || L('aiContextIdsNote')],
      ['pvDmlImpact', labels.dmlImpact || L('moreDmlImpact'), labels.dmlImpactNote || L('dmlImpactNote')],
      // B-60: 回滚计划（只读弹框，不执行）。
      ['pvRollback', labels.rollback || L('rollback'), labels.rollbackNote || L('rollbackNote')],
      ['pvOpenConsole', labels.openConsole || L('openConsole'), labels.openConsoleNote || L('openConsoleNote')],
    ];
    for (let i = 0; i < moreItems.length; i++) {
      const button = node(moreItems[i][0]);
      if (!button) { continue; }
      button.textContent = moreItems[i][1];
      button.title = moreItems[i][2];
      button.setAttribute('aria-label', moreItems[i][2] || moreItems[i][1]);
    }
    // The dialog's fixed action row.
    setText(node('pvExecute'), labels.execute || L('execute'));
    const executeButton = node('pvExecute');
    if (executeButton) {
      executeButton.disabled = true;
      executeButton.title = labels.executeNote || L('executeNote');
    }
    setText(node('pvCopySql'), labels.copySql || L('copySql'));
    setText(node('pvCopyClose'), L('copySqlAndClose'));
    const copyClose = node('pvCopyClose');
    if (copyClose) {
      copyClose.title = L('copyCloseNote');
      copyClose.setAttribute('aria-label', L('copyCloseNote'));
    }
    setText(node('pvCancel'), L('cancel'));
    // The tab's own action row (the reference's two text buttons). "执行 SQL"
    // has no execution channel in this build and says so; "复制 SQL" is the
    // primary action, exactly like the reference's `PRIMARY_BOTTOM_INDEX = 1`.
    setText(node('pvTabExecute'), labels.execute || L('execute'));
    const tabExecute = node('pvTabExecute');
    if (tabExecute) {
      tabExecute.disabled = true;
      tabExecute.title = labels.executeNote || L('executeNote');
    }
    setText(node('pvCopy'), labels.copySql || L('copySql'));
    const bannerClose = node('pvBannerClose');
    if (bannerClose) {
      bannerClose.textContent = '\u00d7';
      bannerClose.title = labels.bannerDismiss || '';
      bannerClose.setAttribute('aria-label', labels.bannerDismiss || '');
    }
    setText(node('pvInputHint'), labels.hintInput);
    const buttons = tabButtons();
    for (let tabIndex = 0; tabIndex < buttons.length; tabIndex++) {
      const key = buttons[tabIndex].getAttribute('data-pvtab');
      buttons[tabIndex].textContent = labels[PV_TAB_KEYS[key]] || key;
    }
    updateCompactControl();
    updateModeControls();
    updateParamsActions();
  }

  // Editable parameters (lane L27 / C06) --------------------------------
  // One row per `?` the render produced. `model.parameters` carries the
  // `#{}` name, its class, the placeholder an empty box shows and the value the
  // render bound; a model without it (an older host, a command-built model)
  // falls back to the ordinal rows this page shipped before.
  // The structural signature decides whether the rows have to be rebuilt. The
  // bound value is deliberately not part of it: the host re-pushes a state after
  // every `preview-params`, and rebuilding on a value change would take the
  // caret away from the box the reader is typing in (the Playwright acceptance
  // run saw the box replaced ~150 ms after every keystroke, focus back on
  // `body`). Values are written in place by `syncParamValues` instead.
  function paramSignature(parameters, params) {
    if (parameters.length) {
      const parts = [];
      for (let i = 0; i < parameters.length; i++) {
        const p = parameters[i] || {};
        parts.push([p.name, p.kind, p.placeholder, p.warning,
          p.injected ? '1' : '0'].join('\u0002'));
      }
      return parts.join('\u0001');
    }
    return 'n=' + params.length;
  }

  /** Writes the render's bound values into the boxes that already exist.
   *  The focused box is left alone: the reader's text is the newer value, and
   *  assigning `value` would also reset the caret. */
  function syncParamValues(parameters, params) {
    const host = node('pvParamsList');
    if (!host) { return; }
    const boxes = host.querySelectorAll('.pv-param-input');
    for (let i = 0; i < boxes.length; i++) {
      const box = boxes[i];
      if (box === doc.activeElement) { continue; }
      const meta = parameters[i] || null;
      const value = meta ? (meta.value || '') : (params[i] == null ? '' : params[i]);
      if (box.value !== value) { box.value = value; }
    }
  }

  /** Middle-ellipsis for the name column: the head and tail both identify the
   *  parameter, so a very long `#{...}` keeps both ends; the full name is the
   *  tooltip. */
  function middleEllipsis(text, limit) {
    const value = String(text == null ? '' : text);
    const max = limit || 64;
    if (value.length <= max) { return value; }
    const head = Math.ceil((max - 1) / 2);
    const tail = max - 1 - head;
    return value.slice(0, head) + '\u2026' + value.slice(value.length - tail);
  }

  function placeholderFor(meta) {
    if (meta && meta.placeholder) { return meta.placeholder; }
    const key = meta ? PV_PLACEHOLDER_KEYS[meta.kind] : '';
    return key ? L(key) : '';
  }

  /* ---- Named schemes and the parameter history (B-41 / B-42) --------------
   *
   * The host keeps both in the plugin storage and rides them on every state
   * push (`presets.items` / `presets.history` / `presets.methodKey`), so the
   * page never asks for them: it paints the list, sends the ops
   * (`preview-preset-save` / `-apply` / `-rename` / `-delete` / `-bind`) and
   * fills each parameter box's drop-down from the history.
   *
   * `methodKey` is the statement the render came from. A scheme bound to it is
   * filled in once, the first time that key shows up — the reference's
   * "绑定后打开该方法自动带出". Once applied, the key is remembered so a later
   * push (the rebind this very apply triggers, a condition toggle) cannot
   * apply it again over values the reader has since typed.
   */
  let pvPresetSig = null;
  let pvPresetAppliedKey = '';

  function presetItems() {
    const block = preview.presets || {};
    return Array.isArray(block.items) ? block.items : [];
  }

  function presetHistory() {
    const block = preview.presets || {};
    return block.history || {};
  }

  function selectedPreset() {
    const select = node('pvPresetSelect');
    if (!select || !select.value) { return null; }
    const items = presetItems();
    for (let i = 0; i < items.length; i++) {
      if (items[i].id === select.value) { return items[i]; }
    }
    return null;
  }

  /** One scheme as the select shows it: its name, and 已绑定 when it carries a
   *  method key. */
  function presetOptionText(item) {
    return item.name + (item.method_key ? ' \u00b7 ' + L('presetBound') : '');
  }

  function applyPresets() {
    const select = node('pvPresetSelect');
    const items = presetItems();
    const bindBox = node('pvPresetBind');
    if (select) {
      // Rebuild only when the list itself changed: a rebuild closes the
      // drop-down and drops the reader's selection.
      let sig = '';
      for (let i = 0; i < items.length; i++) {
        sig += items[i].id + '\u0002' + items[i].name + '\u0002' + (items[i].method_key || '') + '\u0001';
      }
      if (sig !== pvPresetSig) {
        pvPresetSig = sig;
        const keep = select.value;
        while (select.firstChild) { select.removeChild(select.firstChild); }
        const none = doc.createElement('option');
        none.value = '';
        none.textContent = items.length ? L('presetNone') : L('presetEmpty');
        select.appendChild(none);
        for (let i = 0; i < items.length; i++) {
          const option = doc.createElement('option');
          option.value = items[i].id;
          option.textContent = presetOptionText(items[i]);
          select.appendChild(option);
        }
        select.value = items.some(function (item) { return item.id === keep; }) ? keep : '';
      }
      select.disabled = items.length === 0;
    }
    const chosen = selectedPreset();
    if (bindBox) {
      // The box mirrors the selected scheme; with nothing selected it shows
      // what a save would do (bind the new scheme to this method).
      bindBox.checked = chosen ? !!chosen.method_key : !!bindBox.checked;
      bindBox.disabled = !chosen && !(preview.presets || {}).methodKey;
    }
    applyParamHistory();
    autoApplyPreset();
  }

  /** Fills each parameter box's drop-down from the history the host sent.
   *
   *  The drop-down is the platform's own `<datalist>`: it needs no popup
   *  markup, keeps the box editable (the reader can still type a new value)
   *  and is dropped when the name has no history yet. */
  function applyParamHistory() {
    const history = presetHistory();
    const inputs = paramInputs();
    for (let i = 0; i < inputs.length; i++) {
      const input = inputs[i];
      const name = input.getAttribute('data-pvparam') || ('#' + (i + 1));
      const values = Array.isArray(history[name]) ? history[name] : [];
      const listId = 'pvParamHistory' + i;
      let list = node(listId);
      if (!list) {
        list = doc.createElement('datalist');
        list.id = listId;
        (input.parentNode || root).appendChild(list);
      }
      while (list.firstChild) { list.removeChild(list.firstChild); }
      for (let v = 0; v < values.length; v++) {
        const option = doc.createElement('option');
        option.value = String(values[v]);
        list.appendChild(option);
      }
      if (values.length) {
        input.setAttribute('list', listId);
        input.title = input.getAttribute('data-pvfull') || input.title;
      } else {
        input.removeAttribute('list');
      }
    }
  }

  /** A scheme bound to the statement now on screen is filled in once. */
  function autoApplyPreset() {
    const key = (preview.presets || {}).methodKey || '';
    if (!key || key === pvPresetAppliedKey) { return; }
    pvPresetAppliedKey = key;
    const items = presetItems();
    let bound = null;
    for (let i = 0; i < items.length; i++) {
      if ((items[i].method_key || '') === key) { bound = items[i]; break; }
    }
    // No rows to fill yet (a render that carries no parameters): nothing to do,
    // and the key stays remembered so the next push of the same render does not
    // retry.
    if (!bound || paramInputs().length === 0) { return; }
    post({ op: 'preview-preset-apply', id: bound.id });
  }

  /** The values currently in the boxes, in row order. */
  function currentParamValues() {
    const inputs = paramInputs();
    const values = [];
    for (let i = 0; i < inputs.length; i++) { values.push(inputs[i].value); }
    return values;
  }

  /* ---- Batch INSERT column checkboxes (B-44) -----------------------------
   *
   * The host recognises `insert into t (a, b) values (…), (…)` in the SQL it
   * rendered and rides the column list on every push (`batchInsert.columns`,
   * the whole list as rendered, plus `kept`). An unticked column is dropped
   * from the column list and from every value tuple by the host — the page
   * never rewrites SQL — and because the list comes from the render, a column
   * the reader unticked can be ticked back.
   */
  let pvBatchSig = null;

  function batchBlock() {
    const block = (preview.model || {}).batchInsert || {};
    const columns = Array.isArray(block.columns) ? block.columns : [];
    const kept = Array.isArray(block.kept) && block.kept.length ? block.kept : columns;
    return { columns: columns, kept: kept };
  }

  function applyBatchColumns() {
    const host = node('pvBatchCols');
    if (!host) { return; }
    const block = batchBlock();
    if (block.columns.length === 0) {
      host.hidden = true;
      host.textContent = '';
      pvBatchSig = null;
      return;
    }
    host.hidden = false;
    const sig = block.columns.join('\u0002') + '\u0001' + block.kept.join('\u0002');
    if (sig === pvBatchSig) { return; }
    pvBatchSig = sig;
    while (host.firstChild) { host.removeChild(host.firstChild); }
    const title = doc.createElement('div');
    title.className = 'pv-batch-title';
    title.textContent = L('batchTitle');
    title.title = L('batchNote');
    host.appendChild(title);
    const list = doc.createElement('div');
    list.className = 'pv-batch-list';
    for (let i = 0; i < block.columns.length; i++) {
      const label = doc.createElement('label');
      label.className = 'pv-batch-item';
      const box = doc.createElement('input');
      box.type = 'checkbox';
      box.className = 'pv-batch-box';
      box.value = block.columns[i];
      box.checked = block.kept.indexOf(block.columns[i]) >= 0;
      label.appendChild(box);
      const text = doc.createElement('span');
      text.textContent = block.columns[i];
      label.appendChild(text);
      list.appendChild(label);
    }
    host.appendChild(list);
  }

  /** Posts the ticked columns; an empty selection is refused here as well as in
   *  the host, so the last column cannot be unticked by a stray click. */
  function postBatchColumns() {
    const boxes = root.querySelectorAll('.pv-batch-box');
    const columns = [];
    for (let i = 0; i < boxes.length; i++) {
      if (boxes[i].checked) { columns.push(boxes[i].value); }
    }
    if (columns.length === 0) {
      setText(node('pvStatus'), L('batchEmpty'));
      updateFooter();
      applyBatchColumns();
      return;
    }
    post({ op: 'preview-batch-columns', columns: columns });
  }

  /* ---- Multi-value paste dialog (B-43) -----------------------------------
   *
   * The reference's `MultiValuePasteDialog`: an explicit command, not paste
   * interception. The box's initial text is the value box's own text — the
   * system clipboard is never read here (it may hold a password, and the old
   * shape, where the dialog showed something other than what was typed, was a
   * reported bug). Confirm writes the normalised single-line form back.
   */
  let pvMultiRow = -1;

  function multiClosingParen(text) {
    let depth = 0;
    let quote = '';
    for (let i = 0; i < text.length; i++) {
      const ch = text.charAt(i);
      if (quote) { if (ch === quote) { quote = ''; } continue; }
      if (ch === "'" || ch === '"') { quote = ch; continue; }
      if (ch === '(') { depth += 1; }
      if (ch === ')') { depth -= 1; if (depth === 0) { return i; } }
    }
    return -1;
  }

  function pushMultiItem(items, raw) {
    let value = String(raw == null ? '' : raw).trim();
    if (value === '') { return; }
    // Only a whole item wrapped in one pair of quotes loses a layer: `it's`
    // stays as typed (the reference's `PreQuotedLiteral` rule).
    const first = value.charAt(0);
    if ((first === "'" || first === '"') && value.length > 1
      && value.charAt(value.length - 1) === first
      && value.slice(1, -1).indexOf(first) < 0) {
      value = value.slice(1, -1);
    }
    items.push(value);
  }

  /** Splits pasted text into items: quote-aware, wrapper-aware (a whole
   *  `IN ('a','b')` loses its shell first), blank items dropped. */
  function multiTokenize(text) {
    let body = String(text == null ? '' : text).trim();
    body = body.replace(/^(?:not\s+)?in\s*(?=\()/i, '').trim();
    while (body.length > 1 && body.charAt(0) === '('
      && multiClosingParen(body) === body.length - 1) {
      body = body.slice(1, -1).trim();
    }
    const items = [];
    let current = '';
    let quote = '';
    for (let i = 0; i < body.length; i++) {
      const ch = body.charAt(i);
      if (quote) {
        if (ch === quote) {
          if (body.charAt(i + 1) === quote) { current += ch + ch; i += 1; continue; }
          quote = '';
        }
        current += ch;
        continue;
      }
      if (ch === "'" || ch === '"') { quote = ch; current += ch; continue; }
      if (ch === ',' || ch === '\n' || ch === '\r') {
        pushMultiItem(items, current);
        current = '';
        continue;
      }
      current += ch;
    }
    pushMultiItem(items, current);
    return items;
  }

  /** The items the dialog would write back: de-duplicated when asked. */
  function multiItems(text) {
    const items = multiTokenize(text);
    const dedup = node('pvMultiDedup');
    if (!dedup || !dedup.checked) { return items; }
    const seen = {};
    const out = [];
    for (let i = 0; i < items.length; i++) {
      if (seen[items[i]]) { continue; }
      seen[items[i]] = true;
      out.push(items[i]);
    }
    return out;
  }

  /** The single-line form written back into the value box: items joined with
   *  `, `, an item that would re-split quoted (the reference's
   *  `quoteIfNeeded`, so the round trip is idempotent). */
  function multiJoin(items) {
    const parts = [];
    for (let i = 0; i < items.length; i++) {
      const value = items[i];
      const needsQuote = /[,\r\n]/.test(value) || value !== value.trim()
        || /^['"]/.test(value) || /['"]$/.test(value);
      parts.push(needsQuote ? "'" + value.replace(/'/g, "''") + "'" : value);
    }
    return parts.join(', ');
  }

  function refreshMultiDialog() {
    const text = node('pvMultiText');
    const items = multiItems(text ? text.value : '');
    setText(node('pvMultiCount'), L('multiCount').replace('{0}', String(items.length)));
    const ok = node('pvMultiOk');
    // Nothing parsed (blank / only separators): the confirm is refused, as the
    // reference's `isOKActionEnabled` is.
    if (ok) { ok.disabled = items.length === 0; }
  }

  function openMultiDialog(index) {
    const inputs = paramInputs();
    const input = inputs[index];
    if (!input) { return; }
    pvMultiRow = index;
    const overlay = node('pvMulti');
    const text = node('pvMultiText');
    const initial = input.value || '';
    setText(node('pvMultiTitle'), initial.trim() === '' ? L('multiTitlePaste') : L('multiTitleEdit'));
    setText(node('pvMultiHint'), L('multiHint'));
    setText(node('pvMultiDedupLabel'), L('multiDedup'));
    setText(node('pvMultiOk'), L('multiOk'));
    setText(node('pvMultiCancel'), L('multiCancel'));
    if (text) {
      text.value = initial;
      // The caret goes to the end and nothing is selected: the echo is there to
      // be extended, and a select-all would let one stray key clear it all.
      text.focus();
      text.setSelectionRange(initial.length, initial.length);
    }
    if (overlay) { overlay.hidden = false; }
    refreshMultiDialog();
  }

  function closeMultiDialog() {
    const overlay = node('pvMulti');
    if (overlay) { overlay.hidden = true; }
    pvMultiRow = -1;
  }

  function confirmMultiDialog() {
    const text = node('pvMultiText');
    const items = multiItems(text ? text.value : '');
    if (items.length === 0) { return; }
    const inputs = paramInputs();
    const input = inputs[pvMultiRow];
    if (input) {
      input.value = multiJoin(items);
      // The value goes through the same debounced rebind a typed one does.
      onParamInput();
    }
    closeMultiDialog();
  }

  /* ---- Share dialog (B-45) ------------------------------------------------
   *
   * The reference's `ShareDialog`: four formats (a Markdown code block, a
   * Markdown table, the executable SQL, and an HTML page) plus "attach the
   * diagnostics". The text is built by the host — only it holds the model's
   * confidence, warnings and reason — and arrives once on the push that answers
   * `preview-share-format`. Copy goes through the host's clipboard
   * (`preview-share-copy`), because a web view's own clipboard may be refused;
   * the HTML page is the one format the platform can also save to a file.
   */
  function shareFormat() {
    const select = node('pvShareFormat');
    return select && select.value ? select.value : 'markdown';
  }

  function shareDiagnostics() {
    const box = node('pvShareDiag');
    return !!(box && box.checked);
  }

  function requestShare() {
    post({
      op: 'preview-share-format',
      format: shareFormat(),
      diagnostics: shareDiagnostics(),
    });
  }

  function applyShareDialogLabels() {
    setText(node('pvShareTitle'), L('shareTitle'));
    setText(node('pvShareFmtMd'), L('shareFmtMd'));
    setText(node('pvShareFmtTable'), L('shareFmtTable'));
    setText(node('pvShareFmtSql'), L('shareFmtSql'));
    setText(node('pvShareFmtHtml'), L('shareFmtHtml'));
    setText(node('pvShareDiagLabel'), L('shareDiag'));
    const diag = node('pvShareDiag');
    if (diag) {
      diag.title = L('shareDiagNote');
      diag.setAttribute('aria-label', L('shareDiagNote'));
    }
    setText(node('pvShareCopy'), L('shareCopy'));
    setText(node('pvShareSave'), L('shareSave'));
    setText(node('pvShareClose'), L('shareClose'));
    setText(node('pvShareHint'), L('shareHint'));
  }

  function openShareDialog() {
    applyShareDialogLabels();
    const overlay = node('pvShareDlg');
    if (overlay) { overlay.hidden = false; }
    requestShare();
  }

  function closeShareDialog() {
    const overlay = node('pvShareDlg');
    if (overlay) { overlay.hidden = true; }
  }

  /** Fills the dialog from the host's `share` block and shows it. */
  function applyShare(share) {
    if (!share) { return; }
    preview.share = share;
    applyShareDialogLabels();
    const select = node('pvShareFormat');
    if (select && share.format) { select.value = share.format; }
    const diag = node('pvShareDiag');
    if (diag) { diag.checked = !!share.diagnostics; }
    const text = node('pvShareText');
    if (text) { text.value = share.text || ''; }
    // Only the HTML page can be saved to a file on this platform.
    const save = node('pvShareSave');
    if (save) { save.hidden = share.format !== 'html'; }
    const overlay = node('pvShareDlg');
    if (overlay) { overlay.hidden = false; }
  }

  /** Saves the HTML report through the platform's save dialog. */
  function saveShareHtml() {
    const text = node('pvShareText');
    const data = text ? text.value : '';
    if (!data) { return; }
    const bridge = window.openidea;
    if (!bridge || typeof bridge.saveFile !== 'function') {
      // No save dialog on this host: the clipboard is the only way out, and the
      // status line says which one happened.
      post({ op: 'preview-share-copy' });
      return;
    }
    try {
      Promise.resolve(bridge.saveFile({
        name: 'mybatis-sql-preview.html',
        data: data,
        filters: [{ name: 'HTML', extensions: ['html'] }],
      })).catch(function () {
        post({ op: 'preview-share-copy' });
      });
    } catch (error) {
      post({ op: 'preview-share-copy' });
    }
  }

  /* ---- EXPLAIN plan tree (B-62) ------------------------------------------
   *
   * The host sends `plan: {available, dialect, tree, messageKey, next}`. A tree
   * is drawn as indented lines in the plan tab; without one the tab says
   * 计划不可用 with the key the status line carries and the one step that would
   * change it (`next: 'connect'` — this plugin holds no connection, so it is the
   * usual outcome). Nothing here invents a node.
   */
  function planNodeLines(nodes, out) {
    for (let i = 0; i < (nodes || []).length; i++) {
      const node = nodes[i] || {};
      const depth = Math.max(0, Number(node.depth) || 0);
      let line = '';
      for (let d = 0; d < depth; d++) { line += '  '; }
      line += node.label || '';
      if (node.detail) { line += '  ' + node.detail; }
      out.push(line);
      planNodeLines(node.children, out);
    }
  }

  function planText() {
    const plan = preview.plan || {};
    if (plan.available && Array.isArray(plan.tree) && plan.tree.length) {
      const lines = [];
      planNodeLines(plan.tree, lines);
      return lines.join('\n');
    }
    const parts = [L('planUnavailable')];
    if (plan.message_key) { parts.push('[' + plan.message_key + ']'); }
    if (plan.next === 'connect') { parts.push(L('planNextConnect')); }
    return parts.join('\n');
  }

  /* ---- The rollback plan dialog (B-60) -----------------------------------
   *
   * Read-only: the plan comes from the host (the same `core::gen::rollback_plan`
   * the command uses), and nothing here runs SQL. An unavailable plan shows why
   * instead of an empty box.
   */
  function rollbackText(rollback) {
    if (!rollback || !rollback.available) {
      const parts = [L('rollbackEmpty')];
      if (rollback && rollback.message) { parts.push(rollback.message); }
      else if (rollback && rollback.message_key) { parts.push('[' + rollback.message_key + ']'); }
      return parts.join('\n');
    }
    const lines = [];
    if (rollback.snapshot_sql) {
      lines.push(L('rollbackSnapshot'));
      lines.push(rollback.snapshot_sql);
      lines.push('');
    }
    for (let i = 0; i < (rollback.statements || []).length; i++) {
      lines.push(rollback.statements[i]);
    }
    if ((rollback.before_image || []).length) {
      lines.push('');
      lines.push(L('rollbackBeforeImage') + ' ' + rollback.before_image.join(', '));
    }
    for (let n = 0; n < (rollback.notes || []).length; n++) {
      lines.push(rollback.notes[n]);
    }
    return lines.join('\n');
  }

  function applyRollback(rollback) {
    if (!rollback) { return; }
    preview.rollback = rollback;
    setText(node('pvRollbackTitle'), L('rollbackTitle'));
    setText(node('pvRollbackNote'), rollback.available ? L('rollbackReadOnly') : '');
    setText(node('pvRollbackHint'), L('rollbackReadOnly'));
    setText(node('pvRollbackCopy'), L('rollbackCopy'));
    setText(node('pvRollbackClose'), L('rollbackClose'));
    const text = node('pvRollbackText');
    if (text) { text.value = rollbackText(rollback); }
    const copy = node('pvRollbackCopy');
    if (copy) { copy.hidden = !rollback.available; }
    const overlay = node('pvRollbackDlg');
    if (overlay) { overlay.hidden = false; }
  }

  function closeRollbackDialog() {
    const overlay = node('pvRollbackDlg');
    if (overlay) { overlay.hidden = true; }
  }

  function buildParams() {
    const host = node('pvParamsList');
    if (!host) { return; }
    while (host.firstChild) { host.removeChild(host.firstChild); }
    const m = preview.model || {};
    const params = m.params || [];
    const parameters = Array.isArray(m.parameters) ? m.parameters : [];
    const labels = preview.labels || {};
    const count = parameters.length || params.length;
    // The reference budgeted one label width for the whole column: the widest
    // name (after the middle ellipsis) clamped to 80..480 px, never one width
    // per row.
    let widest = 0;
    for (let i = 0; i < count; i++) {
      const meta = parameters[i] || null;
      const full = meta && meta.name
        ? '#' + meta.name
        : (labels.paramsName || '').replace('{0}', String(i + 1));
      widest = Math.max(widest, middleEllipsis(full, 64).length);
    }
    host.style.setProperty(
      '--pv-name-width',
      Math.round(Math.min(480, Math.max(80, widest * 6.9 + 14))) + 'px',
    );
    for (let i = 0; i < count; i++) {
      const meta = parameters[i] || null;
      const row = doc.createElement('div');
      row.className = 'pv-param-row' + (meta && meta.injected ? ' pv-param-injected' : '');
      // The reference's `#source` label beside the value box; the ordinal is
      // the fallback for a model that carries values only.
      const fullName = meta && meta.name
        ? '#' + meta.name
        : (labels.paramsName || '').replace('{0}', String(i + 1));
      const name = doc.createElement('span');
      name.className = 'pv-param-name';
      name.textContent = middleEllipsis(fullName, 64);
      name.title = fullName + (labels.paramsHint ? ' \u2014 ' + labels.paramsHint : '');
      const cell = doc.createElement('span');
      cell.className = 'pv-param-cell';
      const input = doc.createElement('input');
      input.type = 'text';
      input.className = 'pv-param-input';
      input.value = meta ? (meta.value || '') : params[i];
      const placeholder = placeholderFor(meta);
      if (placeholder) { input.placeholder = placeholder; }
      input.autocomplete = 'off';
      input.spellcheck = false;
      // The reference's box tooltip names the source parameter; the label may
      // have been shortened by the middle ellipsis, so the box carries the
      // full name too.
      input.title = fullName;
      input.setAttribute('aria-label', fullName);
      // B-42: the name the host keys the value history by — the `#{}` property
      // when the render knows it, the row's ordinal otherwise (the host's own
      // fallback). The full label is kept for the tooltip `applyParamHistory`
      // restores.
      input.setAttribute('data-pvparam', meta && meta.name ? meta.name : '');
      input.setAttribute('data-pvfull', fullName);
      cell.appendChild(input);
      // The warning mark appears only when the value does not fit the type the
      // statement declared (or inferred); it is a hint, never a gate.
      if (meta && meta.warning) {
        const warn = doc.createElement('span');
        warn.className = 'pv-param-warn';
        warn.textContent = '\u26a0';
        warn.title = meta.warning;
        warn.setAttribute('aria-label', meta.warning);
        cell.appendChild(warn);
      }
      // B-43: the list icon at the tail of the value box opens the multi-value
      // dialog (the reference's MultiValuePasteDialog entry). Every row gets
      // one: the dialog is an explicit "this is several values" command, and
      // which rows hold a collection is the render's call, not the page's.
      const multi = doc.createElement('button');
      multi.type = 'button';
      multi.className = 'pv-param-multi';
      multi.textContent = '\u2630';
      multi.title = L('multiOpenNote');
      multi.setAttribute('aria-label', L('multiOpenNote'));
      multi.setAttribute('data-pvmulti', String(i));
      cell.appendChild(multi);
      row.appendChild(name);
      row.appendChild(cell);
      host.appendChild(row);
    }
    const conditions = Array.isArray(m.conditions) ? m.conditions : [];
    if (count === 0 && conditions.length === 0) {
      const empty = doc.createElement('div');
      empty.className = 'pv-params-empty';
      empty.textContent = labels.paramsEmpty || L('paramsEmpty');
      host.appendChild(empty);
    }
    pvParamsSig = paramSignature(parameters, params);
    // B-42: the freshly built boxes get their drop-downs straight away.
    applyParamHistory();
    // B-44: the batch INSERT's column checkboxes sit above the rows.
    applyBatchColumns();
  }

  // Dynamic conditions (C07) --------------------------------------------
  function conditionSignature(conditions) {
    const parts = [];
    for (let i = 0; i < conditions.length; i++) {
      const condition = conditions[i] || {};
      // The boolean-prefix annotation is part of the row's shape (W6): a row
      // that gains or loses its flag needs a fresh span, so the signature
      // carries it too. B-57: so is `fixed` — it decides whether the box is
      // locked.
      parts.push(
        (condition.id ? condition.id : '')
        + '\u0002' + (condition.flag || '')
        + '\u0002' + (condition.flag_source || '')
        + '\u0002' + (condition.fixed ? '1' : '0')
      );
    }
    return parts.join('\u0001');
  }

  function conditionBoxes() {
    const host = node('pvConditionsList');
    return host ? host.querySelectorAll('.pv-cond-box') : [];
  }

  /** The text of one wrapper boolean-prefix flag, in the host's language.
   *  Unknown (or empty) `flag` yields '', so the row renders no span. */
  function flagText(flag) {
    const labels = preview.labels || {};
    switch (flag) {
      case 'always_true': return labels.flagAlwaysTrue || L('flagAlwaysTrue');
      case 'always_false': return labels.flagAlwaysFalse || L('flagAlwaysFalse');
      case 'default_true': return labels.flagDefaultTrue || L('flagDefaultTrue');
      default: return '';
    }
  }

  /** The flag span's tooltip: the reference's "Boolean flag: {0} → {1}", with
   *  the prefix argument verbatim and the label it produced. */
  function flagTitle(flag, source) {
    const labels = preview.labels || {};
    const text = flagText(flag);
    if (!text) { return ''; }
    return (labels.flagTooltip || L('flagTooltip'))
      .replace('{0}', source == null ? '' : String(source))
      .replace('{1}', text);
  }

  function postConditions(map) {
    post({ op: 'preview-conditions', conditions: map });
  }

  /** The header's single toggle names the action a click performs: with every
   *  branch on it reads "全不选", otherwise "全选" (the reference's T-SelToggle).
   *  B-57: the state is read off the rows the bulk action reaches — a fixed
   *  row the action skips must not make the label claim 全不选. */
  function updateConditionsToggle() {
    const button = node('pvConditionsAll');
    if (!button) { return; }
    const conditions = Array.isArray((preview.model || {}).conditions)
      ? preview.model.conditions : [];
    const boxes = conditionBoxes();
    let all = conditions.length > 0 && boxes.length > 0;
    for (let i = 0; i < boxes.length; i++) {
      const condition = conditions[i];
      if (condition && condition.fixed && !pvIncludeFixed) { continue; }
      if (!boxes[i].checked) { all = false; }
    }
    setText(button, all ? L('selectNone') : L('selectAll'));
  }

  function buildConditions() {
    const block = node('pvConditions');
    if (!block) { return; }
    const labels = preview.labels || {};
    const conditions = Array.isArray((preview.model || {}).conditions)
      ? preview.model.conditions : [];
    setText(node('pvConditionsTitle'), labels.conditions || L('conditions'));
    setText(node('pvConditionsHint'), labels.conditionsHint || '');
    if (conditions.length === 0) {
      block.hidden = true;
      pvConditionsSig = null;
      updateFixedScope();
      updateConditionsToggle();
      return;
    }
    block.hidden = false;
    const host = node('pvConditionsList');
    if (!host) { return; }
    const sig = conditionSignature(conditions);
    if (sig === pvConditionsSig) {
      // Same nodes: only the flags follow the push, so a checkbox keeps focus.
      const boxes = conditionBoxes();
      for (let i = 0; i < boxes.length; i++) {
        const condition = conditions[i] || {};
        boxes[i].checked = !!condition.enabled;
      }
      updateFixedScope();
      updateConditionsToggle();
      return;
    }
    while (host.firstChild) { host.removeChild(host.firstChild); }
    for (let i = 0; i < conditions.length; i++) {
      const condition = conditions[i] || {};
      const row = doc.createElement('label');
      row.className = 'pv-cond-row';
      row.setAttribute('data-cond-kind', condition.kind || 'if');
      if (condition.group) { row.setAttribute('data-cond-group', condition.group); }
      const box = doc.createElement('input');
      box.type = 'checkbox';
      box.className = 'pv-cond-box';
      box.checked = !!condition.enabled;
      box.setAttribute('data-cond-id', condition.id || '');
      // B-57: a fixed row is marked, not locked. Toggling it by hand is still
      // the reader's call (the reference keeps the row's own checkbox live);
      // what the flag buys is that 全选 / 全不选 skip it unless 含固定 is
      // ticked, so a bulk click cannot silently drop `status = 1`.
      if (condition.fixed) {
        row.setAttribute('data-cond-fixed', '1');
        box.title = L('fixedConditionNote');
        box.setAttribute('aria-label', (condition.label || condition.id || '') + ' ' + L('fixedTag'));
      }
      box.addEventListener('change', function () {
        updateConditionsToggle();
        const id = box.getAttribute('data-cond-id');
        if (!id) { return; }
        const map = {};
        map[id] = !!box.checked;
        postConditions(map);
      });
      const text = doc.createElement('span');
      text.className = 'pv-cond-label';
      text.textContent = condition.label || condition.id || '';
      text.title = condition.label || condition.id || '';
      row.appendChild(box);
      row.appendChild(text);
      // A wrapper row's boolean prefix (W6): the reference puts a muted
      // three-way label at the end of the row. Mapper `<if>` rows carry no
      // flag, so they get no span at all.
      const flagLabel = flagText(condition.flag);
      if (flagLabel) {
        const flagSpan = doc.createElement('span');
        flagSpan.className = 'pv-cond-flag';
        flagSpan.setAttribute('data-cond-flag', condition.flag);
        flagSpan.textContent = flagLabel;
        flagSpan.title = flagTitle(condition.flag, condition.flag_source);
        // The span sits inside the row `<label>`, where any click would toggle
        // the checkbox. This one only explains the row (`cursor: help`), so it
        // swallows the click instead of flipping the branch.
        flagSpan.addEventListener('click', function (event) {
          event.preventDefault();
          event.stopPropagation();
        });
        row.appendChild(flagSpan);
      }
      host.appendChild(row);
    }
    pvConditionsSig = sig;
    // B-57: the 含固定 scope entry and the bulk toggle follow the split.
    setText(node('pvFixedScopeLabel'), L('fixedScope'));
    updateFixedScope();
    updateConditionsToggle();
  }

  // The parameter column has no buttons of its own (the reference's
  // `SqlPreviewPanelParamPanel` ends its rows and stops there): a value edit
  // re-renders through the debounce below, and "导入参数" lives in "More".
  // Only that menu entry and the hint line need their availability updated.
  function updateParamsActions() {
    const labels = preview.labels || {};
    const m = preview.model || {};
    const count = Array.isArray(m.parameters) && m.parameters.length
      ? m.parameters.length
      : (m.params || []).length;
    const moreImport = node('pvImportParams');
    if (moreImport) {
      const api = !!(navigator.clipboard && navigator.clipboard.readText);
      moreImport.disabled = count === 0 || !api || clipboardMissing;
      if (moreImport.disabled) {
        moreImport.title = !api || clipboardMissing
          ? (labels.clipboardMissing || '')
          : (labels.paramsEmpty || L('paramsEmpty'));
      } else {
        moreImport.title = L('moreImportParams');
      }
    }
    setText(node('pvParamsHint'), labels.paramsHint);
  }

  // The provenance cell (W43) ----------------------------------------------
  //
  // The reference's 来源 格 is the *source language* (`来源: HQL（已转换）`),
  // and its file location never enters the meta row at all — `sourceLocation`
  // only feeds the share dialog. This build has no source-language field, so
  // the cell carries the one identity it can honestly state:
  //
  //   log row  → `类名#方法`, the reference log list's `basename:line`
  //              equivalent (a row here has no file and no line, so neither is
  //              invented);
  //   editor   → nothing. The dialog is open on that very file, so an absolute
  //              path is not information.
  //
  // `model.source` is untouched either way: the export header, the share
  // dialog and the AI context still read it, and the full string stays in the
  // cell's `title` / `dataset.full` for the share path.
  function paintSource() {
    const wrap = node('pvSource');
    if (!wrap) { return; }
    const m = preview.model || {};
    const source = m.source || '';
    // An older host pushes no `origin`: then no cell, exactly like an editor
    // render (which is what a host without the field could only be).
    const location = m.origin === 'log' ? (m.location || '') : '';
    setText(node('pvSourceValue'), location);
    pvSourceText = location;
    wrap.dataset.full = source;
    // The value ellipsizes; the tooltip carries both ends of the story — the
    // identity in full and, when it differs, the path the render came from.
    wrap.title = location && source && source !== location
      ? location + '\n' + source
      : (location || source);
    wrap.hidden = !location;
  }

  // T-对齐原版（2026-12-24）：调用栈（原版 SqlPreviewPanel 的 meta 行内联摘要 +
  // StackFrameHover 悬停弹层）。只有 agent 通道的日志行带 stackDigest；其它来源
  // （编辑器 / 手输 / 旧 agent）隐藏该段，不猜。帧来自宿主下发的原始快照串。
  let stackDigestText = '';
  let stackFramesList = [];
  let stackLogLine = null;
  let stackOpenTimer = null;
  let stackHideTimer = null;

  function parseStackFrames(digest) {
    const trimmed = String(digest || '').trim();
    if (!trimmed) { return []; }
    const body = trimmed.endsWith('…') ? trimmed.slice(0, -1) : trimmed;
    const parts = body.split('<-');
    const out = [];
    for (let i = 0; i < parts.length; i++) {
      const seg = parts[i].trim();
      if (!seg || seg.indexOf('…') >= 0) { continue; }
      out.push(seg);
    }
    return out;
  }

  function hideStackCard() {
    const card = node('pvStackCard');
    if (card) { card.hidden = true; }
  }

  function cancelStackOpen() {
    if (stackOpenTimer) { clearTimeout(stackOpenTimer); stackOpenTimer = null; }
  }

  function cancelStackHide() {
    if (stackHideTimer) { clearTimeout(stackHideTimer); stackHideTimer = null; }
  }

  function openStackCard() {
    const card = node('pvStackCard');
    const wrap = node('pvStack');
    const framesBox = node('pvStackFrames');
    if (!card || !wrap || !framesBox || !stackDigestText) { return; }
    const m = preview.model || {};
    const thread = m.threadName || '';
    setText(node('pvStackTitle'), thread
      ? L('stackTitleWithThread').replace('{0}', thread)
      : L('stackTitle'));
    setText(node('pvStackCopy'), L('stackCopy'));
    framesBox.textContent = '';
    for (let i = 0; i < stackFramesList.length; i++) {
      (function (frame, index) {
        const text = frame.text;
        const line = document.createElement('button');
        line.type = 'button';
        line.className = 'pv-stackframe' + (frame.agent ? ' agent' : '');
        line.textContent = text;
        if (stackLogLine == null) {
          line.disabled = true;
        } else {
          line.addEventListener('click', function (event) {
            event.stopPropagation();
            post({ op: 'preview-jump-frame', line: stackLogLine, frame: index });
            hideStackCard();
          });
        }
        framesBox.appendChild(line);
      })(stackFramesList[i], i);
    }
    card.hidden = false;
    const box = wrap.getBoundingClientRect();
    const width = card.offsetWidth || 320;
    const height = card.offsetHeight || 200;
    const left = Math.min(box.left, window.innerWidth - width - 6);
    const top = Math.min(box.bottom + 4, window.innerHeight - height - 6);
    card.style.left = Math.max(4, left) + 'px';
    card.style.top = Math.max(4, top) + 'px';
  }

  function scheduleStackOpen() {
    cancelStackHide();
    if (!stackDigestText) { return; }
    const card = node('pvStackCard');
    if (card && !card.hidden) { return; }
    cancelStackOpen();
    stackOpenTimer = setTimeout(function () { stackOpenTimer = null; openStackCard(); }, 400);
  }

  function scheduleStackHide() {
    cancelStackOpen();
    cancelStackHide();
    stackHideTimer = setTimeout(function () { stackHideTimer = null; hideStackCard(); }, 300);
  }

  function paintStack() {
    const wrap = node('pvStack');
    if (!wrap) { return; }
    const m = preview.model || {};
    const digest = m.stackDigest || '';
    stackDigestText = digest;
    // 宿主下发的帧表与日志面板 `stack_frames` / `jump-frame` 同一次解析、同一下标；
    // 旧宿主不带 `stackFrames` 时退回页面自己按 `<-` 切分（只展示，帧下标可能错位）。
    if (Array.isArray(m.stackFrames) && m.stackFrames.length) {
      stackFramesList = m.stackFrames.map(function (f) {
        if (typeof f === 'string') {
          return { text: f, agent: f.indexOf('cn.song.mybatisplus.sqlvis.') === 0 };
        }
        return { text: f.text || '', agent: !!f.agent };
      });
    } else {
      stackFramesList = parseStackFrames(digest).map(function (text) {
        return { text: text, agent: text.indexOf('cn.song.mybatisplus.sqlvis.') === 0 };
      });
    }
    stackLogLine = (m.logLine == null) ? null : m.logLine;
    const value = node('pvStackValue');
    if (value) { value.textContent = m.stackInline || ''; }
    wrap.dataset.full = digest;
    wrap.hidden = !digest;
    if (!digest) { hideStackCard(); }
  }

  // Narrow top rows (W43) --------------------------------------------------
  //
  // Four bands, one mechanism: the classes below, plus the segments'
  // `hidden` attributes. Not a container query — the degradation has to *hide*
  // a segment with `hidden` (a 0-width box is what produced the `类型: 表…部`
  // fragment), and a query cannot set an attribute. The measurement runs on
  // every state push and, when the host has `ResizeObserver`, on every width
  // change, so a resized dialog degrades in place without a re-render.
  const PV_NARROW_META_PX = 760;   // P3: the type segment leaves the row
  const PV_TINY_META_PX = 560;     // the confidence badge leaves as well
  const PV_MINI_META_PX = 460;     // P2: the provenance leaves too
  const PV_MICRO_META_PX = 380;    // P1: and so does the table name
  const PV_COMPACT_BAR_PX = 640;   // Explain folds into "More"
  const PV_WRAP_BAR_PX = 720;      // the action row may wrap rather than crop

  function applyNarrowLayout() {
    const row = node('pvTopRow');
    if (!row) { return; }
    const width = row.clientWidth;
    // A detached / not-yet-laid-out row reports 0: keep the wide layout rather
    // than hiding half the row on a guess.
    const live = width > 0;
    const narrowMeta = live && width < PV_NARROW_META_PX;
    const tinyMeta = live && width < PV_TINY_META_PX;
    const miniMeta = live && width < PV_MINI_META_PX;
    const microMeta = live && width < PV_MICRO_META_PX;
    const compactBar = live && width < PV_COMPACT_BAR_PX;
    const wrapBar = live && width < PV_WRAP_BAR_PX;
    row.classList.toggle('pv-narrow-meta', narrowMeta);
    row.classList.toggle('pv-tiny-meta', tinyMeta);
    row.classList.toggle('pv-mini-meta', miniMeta);
    row.classList.toggle('pv-micro-meta', microMeta);
    row.classList.toggle('pv-compact-bar', compactBar);
    row.classList.toggle('pv-wrap-bar', wrapBar);
    // A segment leaves by priority, whole: never squeezed to 0 (a 0-width box
    // is exactly what cut the label and the value into `类型: 表…部`), and
    // never with its label clipped, because a label does not shrink.
    //   type (P3) < 760 → provenance (P2) < 460 → table (P1) < 380;
    //   the confidence badge is not one of the reference's meta cells at all,
    //   so it goes at 560, before the identities are touched.
    const kindWrap = node('pvKindWrap');
    if (kindWrap) { kindWrap.hidden = narrowMeta || !pvKindText; }
    const tableWrap = node('pvTableWrap');
    if (tableWrap) { tableWrap.hidden = microMeta || !pvTableText; }
    const source = node('pvSource');
    if (source) { source.hidden = miniMeta || !pvSourceText; }
    const badge = node('pvConfidence');
    if (badge) { badge.hidden = tinyMeta || !pvHasConfidence; }
  }

  // Degradation banner (L35b): the reference's honesty strip.
  //
  // B-55: with more than one reason the strip leads with 共 N 条 and the first
  // entry, and keeps the whole text in its tooltip (the reference's
  // `DegradationBanner` — a single line that is cut rather than wrapped, with
  // the full message on hover).
  //
  // B-56: the strip is also home to the Copy button, and the button follows
  // `model.copyKind` — the tier the host copies from, so the label, the
  // visibility and the payload are one decision made on the host. The
  // diagnostics tier (performance advice and no reasons) is the one that used
  // to leave the button hidden; now the strip shows the advice line so the
  // advice has a copy path.
  function bannerKey() {
    const m = preview.model || {};
    // An older host pushes no `copyKind`: then only a reason makes the strip
    // copyable, which is the rule that page always had.
    if (m.copyKind === 'error' || m.copyKind === 'diagnostics') { return m.copyKind; }
    return (m.reason || '').trim() ? 'error' : 'none';
  }

  /** The first line of a reason, cut to one strip's width. */
  function firstLine(text) {
    const value = String(text == null ? '' : text);
    const at = value.indexOf('\n');
    return at < 0 ? value : value.slice(0, at);
  }

  function applyBanner() {
    const banner = node('pvBanner');
    if (!banner) { return; }
    const m = preview.model || {};
    const labels = preview.labels || {};
    const reason = m.reason || '';
    const warnings = Array.isArray(m.warnings) ? m.warnings : [];
    const kind = bannerKey();
    const adviceOnly = kind === 'diagnostics' && !reason.trim();
    if (!m.degraded) {
      // W43: the error text's Copy lives on this row now, so a `partial` render
      // that carries reasons keeps the strip — otherwise the action would
      // vanish for exactly the renders that still have something to say. A
      // render with no reasons at all hides it, as before.
      if (!reason.trim() && !adviceOnly) {
        banner.hidden = true;
        pvBannerDismissed = null;
        return;
      }
    }
    // The strip is dismissed per message: a dismissed advice-only strip stays
    // away until the advice changes, exactly like a dismissed reason.
    const signatureText = adviceOnly ? (m.advice || '') : reason;
    if (pvBannerDismissed === signatureText) { banner.hidden = true; return; }
    const text = node('pvBannerText');
    if (text) {
      if (adviceOnly) {
        text.textContent = m.advice || '';
      } else {
        // 共 N 条 + the first entry; the full text is the tooltip.
        const count = warnings.length;
        const head = count > 1
          ? (labels.warningCount || '').replace('{0}', String(count)) + ' '
          : '';
        text.textContent = (labels.reasonTitle ? labels.reasonTitle + ' ' : '')
          + head + firstLine(reason);
      }
      // The tooltip is the complete text, never the cut line (the reference's
      // `tooltipTextForTest` must be the full message).
      text.title = adviceOnly ? '' : reason;
    }
    banner.hidden = false;
  }

  /** The strip's Copy button: label, visibility and tooltip all from the
   *  host's tier. */
  function applyCopyError() {
    const button = node('pvCopyError');
    if (!button) { return; }
    const kind = bannerKey();
    const label = kind === 'diagnostics'
      ? L('copyDiagnostics')
      : kind === 'warnings' ? L('copyWarnings') : L('copyError');
    button.hidden = kind === 'none';
    setText(button, label);
    button.setAttribute('aria-label', label);
    button.title = label;
  }

  function applyModel() {
    const m = preview.model || {};
    const dialect = preview.dialect || {};
    const labels = preview.labels || {};
    const name = dialect.name || m.dialect || '';
    const suffix = dialect.isDefault ? (labels.dialectDefault || '') : '';
    setText(node('pvDialectChip'), (labels.dialect || L('dialect')) + ' ' + name + suffix);
    const chip = node('pvDialectChip');
    if (chip) { chip.title = dialect.capabilities || ''; }
    // Type: the input kind the render came from (SQL / mapper XML / a wrapper
    // chain).
    const kindText = m.kind === 'sql' ? L('kindSql')
      : m.kind === 'xml' ? L('kindXml')
        : m.kind === 'wrapper' ? (labels.kindWrapper || L('kindWrapper'))
          : (m.kind || '');
    setText(node('pvKindValue'), kindText);
    // The type segment's visibility is decided by `applyNarrowLayout` (it is
    // also the first to leave a narrow row), so the text is kept for it.
    pvKindText = kindText;
    // The table the render knows it touches (a wrapper's entity table). Every
    // other source leaves it empty and the segment hides, rather than guessing
    // a table out of the statement text.
    const table = m.table || '';
    setText(node('pvTableValue'), table);
    pvTableText = table;
    const tableWrap = node('pvTableWrap');
    if (tableWrap) { tableWrap.hidden = !table; }
    // The provenance cell (W43): see `paintSource`.
    paintSource();
    paintStack();
    // Performance advice has its own row under the meta line.
    const perfRow = node('pvPerfRow');
    const advice = node('pvAdvice');
    if (perfRow) { perfRow.hidden = !m.advice; }
    if (advice) { advice.textContent = m.advice || ''; }
    // The strip's Copy follows the host's tier (B-56): visible for reasons and
    // for advice-only renders alike, with the label that names what is copied.
    applyCopyError();
    // The portable export and the compare entries need a statement; with an
    // empty render they stay disabled instead of reporting a failure later.
    const exportButton = node('pvExport');
    if (exportButton) {
      exportButton.disabled = !m.sql;
      exportButton.setAttribute('aria-label', L('morePortableExport'));
    }
    const diffButton = node('pvDiff');
    if (diffButton) { diffButton.disabled = !m.sql; }
    // The tab's own Copy needs a statement, like the reference's disabled
    // action; Execute never enables (this build has no execution channel).
    const tabCopy = node('pvCopy');
    if (tabCopy) { tabCopy.disabled = !m.sql; }
    const shareButton = node('pvShare');
    if (shareButton) { shareButton.disabled = !m.sql; }
    // Explain needs a statement to explain; with an empty render it stays
    // disabled instead of reporting a refusal it cannot produce. Its folded
    // twin (the narrow row's "More" entry) follows the same rule.
    const explainButton = node('pvExplain');
    if (explainButton) { explainButton.disabled = !m.sql; }
    const moreExplain = node('pvMoreExplain');
    if (moreExplain) { moreExplain.disabled = !m.sql; }

    const badge = node('pvConfidence');
    if (badge) {
      const level = (m.confidence === 'partial' || m.confidence === 'unresolved')
        ? m.confidence : '';
      badge.className = level ? 'pv-badge ' + level : 'pv-badge';
      badge.textContent = labels.confidenceLabel || '';
      // `applyNarrowLayout` has the last word on visibility (the badge is the
      // first segment a narrow row drops); it reads this flag.
      pvHasConfidence = !!labels.confidenceLabel;
      badge.hidden = !pvHasConfidence;
    }

    const params = m.params || [];
    const parameters = Array.isArray(m.parameters) ? m.parameters : [];
    // Rebuild the inputs only when the parameter list itself changed: a push
    // that carries the same list must leave the user's edits — and the caret —
    // alone, so its values are written into the existing boxes.
    if (paramSignature(parameters, params) !== pvParamsSig) {
      buildParams();
    } else {
      syncParamValues(parameters, params);
    }
    updateParamsActions();
    buildConditions();
    // The "参数" header follows the condition section (the reference only adds
    // it when another section precedes it), and the preset fold exists only
    // while there is a statement to save values for.
    const conditions = Array.isArray(m.conditions) ? m.conditions : [];
    const paramCount = parameters.length || params.length;
    const paramsHead = node('pvParamsHead');
    if (paramsHead) { paramsHead.hidden = conditions.length === 0 || paramCount === 0; }
    const preset = node('pvPresetBlock');
    if (preset) { preset.hidden = !m.sql; }

    // Conditional tabs: SQL always, 原文 when the source differs, 列信息 when
    // the render supplied columns.
    const raw = tabs().raw || '';
    const sql = tabs().sql || '';
    const columns = tabs().columns || '';
    const tabStrip = node('pvTabs');
    const showRaw = !!raw && raw !== sql;
    const showColumns = !!columns;
    const buttons = tabButtons();
    let availableCount = 0;
    for (let tabIndex = 0; tabIndex < buttons.length; tabIndex++) {
      const key = buttons[tabIndex].getAttribute('data-pvtab');
      // B-62: the plan tab appears only once the host sent a plan (a tree or an
      // unavailable reason), so a preview that never ran 执行计划 has no empty tab.
      const showPlan = !!preview.plan;
      const show = key === 'sql' || (key === 'raw' && showRaw)
        || (key === 'columns' && showColumns) || (key === 'plan' && showPlan);
      buttons[tabIndex].hidden = !show;
      if (show) { availableCount += 1; }
      buttons[tabIndex].title = key === 'columns' && !columns
        ? (labels.columnsEmpty || '') : '';
    }
    if (tabStrip) { tabStrip.hidden = availableCount <= 1; }
    if (preview.tab !== 'sql') {
      const current = root.querySelector('.pv-tab[data-pvtab="' + preview.tab + '"]');
      if (!current || current.hidden) { selectTab('sql'); }
    }
    applyBanner();
    applyStatementPicker();
    applyNarrowLayout();
    updateCompactControl();
    updateModeControls();
  }

  /**
   * Renders one `tabs.preview` payload (the shape `workbench::preview_tab`
   * builds): the model, the labels, the read-only dialect block, the status
   * line, and whether this push rewrites the input box.
   */
  function applyTab(tab) {
    if (!tab) { return; }
    preview.model = tab.model || {};
    preview.labels = tab.labels || {};
    preview.dialect = tab.dialect || {};
    // B-41 / B-42: the named schemes and the parameter history ride every push
    // (the host keeps them in memory, so this costs nothing). Absent (an older
    // host) keeps what the page has.
    if (tab.presets) { preview.presets = tab.presets; }
    // B-45: the share dialog's text arrives once, on the push that answers the
    // request; the page keeps it in the textarea from there on.
    if (tab.share) { applyShare(tab.share); }
    // B-62: the plan view decides whether the 执行计划 tab exists at all.
    preview.plan = tab.plan || null;
    // B-60: the rollback dialog opens when the host answers with a plan (or a
    // refusal) — the op is the only thing that sets it.
    if (tab.rollback) { applyRollback(tab.rollback); }
    // The display state travels with every push. Absent (an older host, the
    // standalone page's first paint) keeps what the page has, so a missing
    // field never resets a choice the reader made.
    if (tab.display) {
      // The mode shape is current; the two legacy switches (an older host)
      // still map onto it so nothing the reader chose is lost.
      let mode = tab.display.mode;
      if (!mode) {
        mode = tab.display.vertical ? 'vertical'
          : tab.display.keywordWrap ? 'keyword_wrap' : 'normal';
      }
      preview.mode = modeOf(mode);
      preview.compact = !!tab.display.compact;
      preview.display = { mode: preview.mode, compact: preview.compact };
    }
    applyLabels();
    // A render that rewrote the input also re-arms the degradation strip: a
    // dismissed banner must come back when the render changed.
    if (tab.replaceInput) { pvBannerDismissed = null; }
    applyModel();
    // Only an op that rewrote the model asks for the input box to be
    // overwritten; every other state push leaves what the user typed.
    if (tab.replaceInput) {
      const editor = node('pvInput');
      if (editor) { editor.value = tabs().raw || ''; }
    }
    applyInputHint();
    setText(node('pvStatus'), tab.status ? tab.status.text : '');
    updateFooter();
    const sig = signature();
    if (sig !== pvSig) { renderTab(); }
  }

  // "更多" fold: the reference's low-frequency actions behind one button.
  function closeMore() {
    const menu = node('pvMoreMenu');
    const more = node('pvMore');
    if (menu) { menu.hidden = true; }
    if (more) { more.setAttribute('aria-expanded', 'false'); }
  }

  function on(id, handler) {
    const target = node(id);
    if (target) { target.addEventListener('click', handler); }
  }

  /* ---- Export (B-12) ------------------------------------------------------
   * The platform's save dialog is the only writer: the page asks for no path,
   * so no `fs.write:<path>` grant is needed. `window.openidea.saveFile({name,
   * data, filters})` is documented under "Web views" in the platform's
   * `plugins/README.md`; on a host that does not offer it the same text goes to
   * the host's Output channel (`preview-export`), which is what this entry did
   * before, so the button is never a dead end.
   */
  const SQL_FILTERS = [{ name: 'SQL', extensions: ['sql'] }];

  function pad2(value) { return (value < 10 ? '0' : '') + value; }

  function exportFileName() {
    const now = new Date();
    const stamp = '' + now.getFullYear() + pad2(now.getMonth() + 1) + pad2(now.getDate()) +
      '-' + pad2(now.getHours()) + pad2(now.getMinutes()) + pad2(now.getSeconds());
    return 'sqlv-preview-' + stamp + '.sql';
  }

  /* The file's body: the same header the host writes on the Output fallback
     (`-- dialect, confidence, source`), then the formatted statement — the tab
     a reader would copy. */
  function exportText() {
    const model = preview.model || {};
    const tabs = model.tabs || {};
    const body = (tabs.formatted || model.sql || '').replace(/\s+$/, '');
    if (!body) { return ''; }
    const dialect = model.dialect || (preview.dialect || {}).name || '';
    const confidence = model.confidence || 'n/a';
    const source = model.source || 'pasted';
    return '-- mybatis-sql workbench export (dialect: ' + dialect +
      ', confidence: ' + confidence + ')\n-- source: ' + source + '\n' + body + '\n';
  }

  function setStatusText(text) {
    setText(node('pvStatus'), text || '');
    updateFooter();
  }

  function baseName(path) {
    const parts = String(path || '').split(/[\\/]/);
    return parts[parts.length - 1] || String(path || '');
  }

  function exportSql() {
    const text = exportText();
    const labels = preview.labels || {};
    if (!text) {
      setStatusText(labels.exportEmpty || '');
      return;
    }
    const bridge = window.openidea;
    if (!bridge || typeof bridge.saveFile !== 'function') {
      // No dialog on this host: the host's Output channel still gets the file's
      // exact contents, and its own status line says so.
      post({ op: 'preview-export' });
      return;
    }
    let saving;
    try {
      saving = bridge.saveFile({ name: exportFileName(), data: text, filters: SQL_FILTERS });
    } catch (error) {
      post({ op: 'preview-export' });
      return;
    }
    Promise.resolve(saving).then(function (path) {
      if (path) {
        setStatusText(String(labels.exportSaved || '').replace('{0}', baseName(path)));
      } else {
        setStatusText(labels.exportCancelled || '');
      }
    }).catch(function () {
      // A refused dialog (no user gesture, host gone) still leaves the host's
      // own export path, so the action is not silently lost.
      post({ op: 'preview-export' });
    });
  }

  // Actions -------------------------------------------------------------
  on('pvResolve', function () {
    post({ op: 'preview-render', text: inputText(), kind: '' });
  });
  on('pvFormat', function () {
    post({ op: 'preview-format', text: inputText() });
  });
  on('pvLoadFile', function () { post({ op: 'preview-load-file' }); });
  on('pvClear', function () { post({ op: 'preview-clear' }); });
  // Lane L48: the dialog shell. In the tab this entry asks the host to reveal
  // the dialog (`views::reveal` runs in that message's context); in the dialog
  // itself the entry is hidden and this handler closes the dialog instead.
  function closeDialog() {
    if (!dialogBridge || typeof dialogBridge.close !== 'function') { return; }
    try {
      // `openidea.dialog.close()` resolves after the host closed the dialog. A
      // rejection (already closed, host gone) must not surface as an unhandled
      // one: this page has no error surface of its own.
      const result = dialogBridge.close();
      if (result && typeof result.catch === 'function') { result.catch(function () {}); }
    } catch (error) { /* the dialog is already gone */ }
  }
  on('pvOpenDialog', function () {
    if (dialogBridge) { closeDialog(); return; }
    post({ op: 'preview-open-dialog' });
  });
  on('pvClose', closeDialog);
  on('pvCopy', function () { post({ op: 'preview-copy' }); });
  // The dialog's fixed action row.
  on('pvCopySql', function () { post({ op: 'preview-copy' }); });
  on('pvCopyClose', function () {
    post({ op: 'preview-copy' });
    closeDialog();
  });
  on('pvCancel', closeDialog);
  on('pvCopyError', function () { closeMore(); post({ op: 'preview-copy-error' }); });
  // Explain, second home (W43): below 640 px the action row folds it into
  // "More" rather than cropping it. Same op, same disabled rule.
  on('pvMoreExplain', function () { closeMore(); post({ op: 'preview-explain' }); });
  on('pvExport', function () { closeMore(); exportSql(); });
  // Diff / Share (lane L44): both close the fold first, so the menu never sits
  // over the diff tab the host opens.
  on('pvDiff', function () { closeMore(); post({ op: 'preview-diff' }); });
  // B-45: 分享打开对话框（四档格式 + 附诊断信息）；文本由宿主生成。
  on('pvShare', function () { closeMore(); openShareDialog(); });
  on('pvShareCopy', function () {
    // An older host never sent a share text: its quick-copy op is the fallback,
    // so the button is never dead.
    if (!preview.share || !preview.share.text) {
      post({ op: 'preview-share' });
      return;
    }
    post({ op: 'preview-share-copy' });
  });
  on('pvShareSave', saveShareHtml);
  on('pvShareClose', closeShareDialog);
  // B-60: the rollback plan dialog (read-only).
  on('pvRollback', function () { closeMore(); post({ op: 'preview-rollback-plan' }); });
  on('pvRollbackCopy', function () { post({ op: 'preview-rollback-copy' }); });
  on('pvRollbackClose', closeRollbackDialog);
  // D-23b: 只预填不执行；没有数据源时宿主复制到剪贴板并在状态行说明。
  on('pvOpenConsole', function () { closeMore(); post({ op: 'preview-open-console' }); });
  const rollbackOverlay = node('pvRollbackDlg');
  if (rollbackOverlay) {
    rollbackOverlay.addEventListener('click', function (event) {
      if (event.target === rollbackOverlay) { closeRollbackDialog(); }
    });
  }
  const shareFormatBox = node('pvShareFormat');
  if (shareFormatBox) { shareFormatBox.addEventListener('change', requestShare); }
  const shareDiagBox = node('pvShareDiag');
  if (shareDiagBox) { shareDiagBox.addEventListener('change', requestShare); }
  const shareOverlay = node('pvShareDlg');
  if (shareOverlay) {
    shareOverlay.addEventListener('click', function (event) {
      if (event.target === shareOverlay) { closeShareDialog(); }
    });
  }
  // AI context / DML impact (B-01): both are built on the host from what the
  // render already knows; `idents` adds the table/column names to the snippet.
  on('pvAiContext', function () { closeMore(); post({ op: 'ai-context', idents: false }); });
  on('pvAiContextIds', function () { closeMore(); post({ op: 'ai-context', idents: true }); });
  on('pvDmlImpact', function () { closeMore(); post({ op: 'dml-impact' }); });
  // Format in the result toolbar selects the reference's display mode; it never
  // rewrites the source text on the input half.
  on('pvFormatPreview', function () {
    setMode(preview.mode === 'formatted' ? 'normal' : 'formatted');
  });
  // Refresh (L35b): the reference re-runs the render on the pane's current
  // input; the host re-parses it (and falls back to the model's own text when
  // the box is empty), so a stale render is one click away from fresh.
  on('pvRefresh', function () {
    post({ op: 'preview-refresh', text: inputText(), kind: '' });
  });
  // Explain (B-02): the host runs the `explain` command on the rendered
  // statement and pushes the outcome back on the status line; the report itself
  // lands in the Output channel.
  on('pvExplain', function () { post({ op: 'preview-explain' }); });
  on('pvMore', function (event) {
    if (event) { event.stopPropagation(); }
    const menu = node('pvMoreMenu');
    const more = node('pvMore');
    if (!menu) { return; }
    menu.hidden = !menu.hidden;
    if (more) { more.setAttribute('aria-expanded', menu.hidden ? 'false' : 'true'); }
  });
  on('pvBannerClose', function () {
    // Dismissed per message: the advice-only strip is keyed by the advice
    // line, a reason strip by the reason text (the same key `applyBanner`
    // compares against).
    const m = preview.model || {};
    pvBannerDismissed = bannerKey() === 'diagnostics' && !(m.reason || '').trim()
      ? (m.advice || '')
      : (m.reason || '');
    const banner = node('pvBanner');
    if (banner) { banner.hidden = true; }
  });
  doc.addEventListener('click', function (event) {
    const menu = node('pvMoreMenu');
    if (!menu || menu.hidden) { return; }
    const more = node('pvMore');
    if (event.target !== menu && !menu.contains(event.target) && event.target !== more) {
      closeMore();
    }
  });
  doc.addEventListener('keydown', function (event) {
    if (event.key !== 'Escape') { return; }
    const menu = node('pvMoreMenu');
    const menuOpen = !!(menu && !menu.hidden);
    closeMore();
    // Lane L48: in a dialog, Escape closes it — the platform hands the key to
    // the page first (a page that calls `preventDefault()` keeps it). The one
    // key the page keeps for itself is the first Escape with the "More" fold
    // open; the next one closes the dialog. In the tab mount `dialogBridge` is
    // null, so nothing is prevented and the panel's own behaviour is unchanged.
    if (dialogBridge && !menuOpen) {
      event.preventDefault();
      closeDialog();
    }
  });

  // Lane L27→原版对齐：参数值改动即写入 SQL。原版 `buildParamRow` 的
  // `DocumentListener` 每击键都调 `scheduleRender`（150 ms 防抖），没有
  // 「重绑定」按钮；这里同样只在停手后发一次，避免每击键重建整条语句。
  const PARAM_DEBOUNCE_MS = 150;
  let paramTimer = 0;
  function postParamValues() {
    const inputs = paramInputs();
    const values = [];
    for (let i = 0; i < inputs.length; i++) { values.push(inputs[i].value); }
    post({ op: 'preview-params', values: values });
  }
  function onParamInput() {
    if (paramTimer) { clearTimeout(paramTimer); }
    paramTimer = setTimeout(function () {
      paramTimer = 0;
      postParamValues();
    }, PARAM_DEBOUNCE_MS);
  }
  const paramsHost = node('pvParamsList');
  if (paramsHost) {
    paramsHost.addEventListener('input', onParamInput);
    paramsHost.addEventListener('change', onParamInput);
    // B-43: the list icon at the tail of a value box opens the multi-value
    // dialog for that row.
    paramsHost.addEventListener('click', function (event) {
      const target = event.target;
      if (!target || !target.getAttribute) { return; }
      const index = target.getAttribute('data-pvmulti');
      if (index === null || index === undefined) { return; }
      event.preventDefault();
      openMultiDialog(Number(index));
    });
  }
  // B-43: the dialog's own controls. Escape closes it without writing back.
  const multiText = node('pvMultiText');
  if (multiText) { multiText.addEventListener('input', refreshMultiDialog); }
  const multiDedup = node('pvMultiDedup');
  if (multiDedup) { multiDedup.addEventListener('change', refreshMultiDialog); }
  on('pvMultiOk', confirmMultiDialog);
  on('pvMultiCancel', closeMultiDialog);
  const multiOverlay = node('pvMulti');
  if (multiOverlay) {
    multiOverlay.addEventListener('click', function (event) {
      // A click on the dimmed backdrop cancels; a click inside the box stays.
      if (event.target === multiOverlay) { closeMultiDialog(); }
    });
  }
  doc.addEventListener('keydown', function (event) {
    if (event.key !== 'Escape') { return; }
    const overlay = node('pvMulti');
    if (overlay && !overlay.hidden) {
      event.preventDefault();
      event.stopPropagation();
      closeMultiDialog();
      return;
    }
    // B-45: the share dialog closes on Escape as well, and takes the key before
    // the dialog shell (which would close the whole preview dialog).
    const share = node('pvShareDlg');
    if (share && !share.hidden) {
      event.preventDefault();
      event.stopPropagation();
      closeShareDialog();
      return;
    }
    const rollback = node('pvRollbackDlg');
    if (rollback && !rollback.hidden) {
      event.preventDefault();
      event.stopPropagation();
      closeRollbackDialog();
    }
  }, true);
  // B-44: ticking a column posts the whole ticked list; the host rebuilds the
  // statement from the render and pushes the new SQL back.
  const batchHost = node('pvBatchCols');
  if (batchHost) { batchHost.addEventListener('change', postBatchColumns); }
  // B-41: 命名方案的四条动作 —— 保存当前值 / 重命名 / 删除 / 绑定，加上选中即
  // 套用。方案本身在宿主那边（插件 storage），页面只发 op，列表由下一次推送
  // 画回来。
  on('pvPresetSave', function () {
    const nameBox = node('pvPresetName');
    const bindBox = node('pvPresetBind');
    post({
      op: 'preview-preset-save',
      name: nameBox ? nameBox.value.trim() : '',
      values: currentParamValues(),
      bind: !!(bindBox && bindBox.checked),
    });
  });
  on('pvPresetManage', function () {
    const chosen = selectedPreset();
    const nameBox = node('pvPresetName');
    if (!chosen || !nameBox) { return; }
    post({ op: 'preview-preset-rename', id: chosen.id, name: nameBox.value.trim() });
  });
  on('pvPresetDelete', function () {
    const chosen = selectedPreset();
    if (!chosen) { return; }
    post({ op: 'preview-preset-delete', id: chosen.id });
  });
  const presetSelectBox = node('pvPresetSelect');
  if (presetSelectBox) {
    presetSelectBox.addEventListener('change', function () {
      const chosen = selectedPreset();
      // The name box starts from the scheme's own name, so 重命名 edits it
      // instead of asking for it again.
      const nameBox = node('pvPresetName');
      if (nameBox && chosen) { nameBox.value = chosen.name; }
      applyPresets();
      if (chosen) { post({ op: 'preview-preset-apply', id: chosen.id }); }
    });
  }
  const presetBindBox = node('pvPresetBind');
  if (presetBindBox) {
    presetBindBox.addEventListener('change', function () {
      const chosen = selectedPreset();
      // With nothing selected the box is a save-time option only; it rides
      // `preview-preset-save` when the reader saves.
      if (!chosen) { return; }
      post({ op: 'preview-preset-bind', id: chosen.id, bind: !!presetBindBox.checked });
    });
  }
  // C07: the section header's toggle flips every branch at once; the map is
  // complete, so the host applies exactly what the page shows.
  //
  // B-57 (the reference's FR-0049 / `ConditionToggle.fixed`): a fixed
  // condition always takes part at runtime, so 全选 / 全不选 leave it alone —
  // switching `eq("status", 1)` off would show a preview the machine never
  // runs. The header's 含固定 scope checkbox opts the fixed rows back in; it
  // is page state only and never persisted (the reference keeps it in memory
  // for the same reason: a persisted "on" would one day turn 全不选 into
  // "also clear status = 1" without the reader knowing).
  let pvIncludeFixed = false;

  /** `{ fixed: [...], toggleable: [...] }` by the model's own flag. */
  function splitConditions() {
    const conditions = (preview.model || {}).conditions || [];
    const fixed = [];
    const toggleable = [];
    for (let i = 0; i < conditions.length; i++) {
      (conditions[i].fixed ? fixed : toggleable).push(conditions[i]);
    }
    return { fixed: fixed, toggleable: toggleable };
  }

  function updateFixedScope() {
    const wrap = node('pvFixedScopeWrap');
    const box = node('pvFixedScope');
    if (!wrap || !box) { return; }
    const split = splitConditions();
    // Built only when there is something to opt back in and something to
    // toggle; with only fixed rows the whole batch group is meaningless, so
    // the bulk toggle is disabled rather than left looking live.
    const relevant = split.fixed.length > 0 && split.toggleable.length > 0;
    wrap.hidden = !relevant;
    if (!relevant) { pvIncludeFixed = false; }
    box.checked = pvIncludeFixed;
    box.disabled = !relevant;
    const bulk = node('pvConditionsAll');
    if (bulk) { bulk.disabled = split.toggleable.length === 0; }
  }

  function setAllConditions(value) {
    const conditions = (preview.model || {}).conditions || [];
    if (!conditions.length) { return; }
    // Fixed rows are out of scope unless the reader ticked 含固定.
    const inScope = function (condition) { return pvIncludeFixed || !condition.fixed; };
    const map = {};
    for (let i = 0; i < conditions.length; i++) {
      if (!inScope(conditions[i])) { continue; }
      map[conditions[i].id] = value;
    }
    const boxes = conditionBoxes();
    for (let i = 0; i < boxes.length; i++) {
      const condition = conditions[i];
      if (condition && !inScope(condition)) { continue; }
      boxes[i].checked = value;
    }
    updateConditionsToggle();
    postConditions(map);
  }
  on('pvConditionsAll', function () {
    const conditions = (preview.model || {}).conditions || [];
    if (!conditions.length) { return; }
    // The toggle's state is read off the rows the bulk action can reach: a
    // fixed row that stays on must not make the button say 全不选 when every
    // switchable row is already off.
    const boxes = conditionBoxes();
    let all = true;
    let seen = 0;
    for (let i = 0; i < boxes.length; i++) {
      const condition = conditions[i];
      if (!condition || (condition.fixed && !pvIncludeFixed)) { continue; }
      seen += 1;
      if (!boxes[i].checked) { all = false; }
    }
    // No row the bulk action can reach: nothing to flip.
    if (seen === 0) { return; }
    setAllConditions(!all);
  });
  const fixedScopeBox = node('pvFixedScope');
  if (fixedScopeBox) {
    fixedScopeBox.addEventListener('change', function () {
      pvIncludeFixed = !!fixedScopeBox.checked;
      updateConditionsToggle();
    });
  }
  // Clear the parameter values; the reference's `panel.param.clear` does the
  // same in its condition header. The branch switches are untouched.
  on('pvConditionsClear', function () {
    const inputs = paramInputs();
    for (let i = 0; i < inputs.length; i++) { inputs[i].value = ''; }
    const values = [];
    for (let i = 0; i < inputs.length; i++) { values.push(''); }
    post({ op: 'preview-params', values: values });
  });
  on('pvImportParams', function () { closeMore(); importFromClipboard(); });
  function importFromClipboard() {
    if (!(navigator.clipboard && navigator.clipboard.readText)) {
      clipboardMissing = true;
      updateParamsActions();
      return;
    }
    navigator.clipboard.readText().then(function (text) {
      const parts = String(text || '').split(/[\r\n,]+/);
      const values = [];
      for (let i = 0; i < parts.length; i++) {
        const value = parts[i].trim();
        if (value !== '') { values.push(value); }
      }
      if (values.length === 0) {
        setText(node('pvStatus'), (preview.labels || {}).importFailed || '');
        updateFooter();
        return;
      }
      const inputs = paramInputs();
      for (let j = 0; j < inputs.length && j < values.length; j++) {
        inputs[j].value = values[j];
      }
      const note = ((preview.labels || {}).imported || '').replace('{0}', String(values.length));
      setText(node('pvStatus'), note);
      updateFooter();
    }).catch(function (error) {
      const message = (error && error.message) ? error.message : '';
      if (error && error.name === 'NotAllowedError') { clipboardMissing = true; }
      updateParamsActions();
      setText(node('pvStatus'), ((preview.labels || {}).importFailed || '').replace('{0}', message));
      updateFooter();
    });
  }
  // B-01: no rollback entry - the panel holds no table/primary-key metadata, so
  // the preview-rollback op could only ever refuse (the workbench test
  // rollback_refuses_without_primary_key_metadata pins that refusal).

  // Statement picker (lane L45): the host re-renders the chosen id out of the
  // mapper document it kept, and the push that follows carries the new SQL.
  const statementSelect = node('pvStatement');
  if (statementSelect) {
    statementSelect.addEventListener('change', function () {
      post({ op: 'preview-statement', id: statementSelect.value });
    });
  }
  // Display controls (lane L45 + this lane's mode buttons).
  on('pvKeywordWrap', function () {
    setMode(preview.mode === 'keyword_wrap' ? 'normal' : 'keyword_wrap');
  });
  on('pvVertical', function () {
    setMode(preview.mode === 'vertical' ? 'normal' : 'vertical');
  });
  on('pvMode', function () { toggleCompact(); });

  const innerTabs = tabButtons();
  for (let index = 0; index < innerTabs.length; index++) {
    (function (element) {
      element.addEventListener('click', function () {
        selectTab(element.getAttribute('data-pvtab'));
      });
    })(innerTabs[index]);
  }

  const editor = node('pvInput');
  if (editor) {
    editor.addEventListener('input', applyInputHint);
    editor.addEventListener('keydown', function (event) {
      if ((event.ctrlKey || event.metaKey) && event.key === 'Enter') {
        event.preventDefault();
        post({ op: 'preview-render', text: editor.value, kind: '' });
      }
    });
  }

  // Splitter ------------------------------------------------------------
  const paneTop = node('pvPaneTop');
  const splitter = node('pvSplitter');
  let dragging = false;

  function panelRect() { return root.getBoundingClientRect(); }
  function setTopFraction(fraction) {
    if (!paneTop) { return; }
    const clamped = Math.min(0.8, Math.max(0.15, fraction));
    paneTop.style.flexBasis = (clamped * 100) + '%';
  }
  function topFraction() {
    const rect = panelRect();
    if (!paneTop || !rect || rect.height <= 0) { return 0.4; }
    return paneTop.getBoundingClientRect().height / rect.height;
  }

  if (splitter) {
    splitter.addEventListener('pointerdown', function (event) {
      dragging = true;
      splitter.classList.add('dragging');
      if (splitter.setPointerCapture) {
        splitter.setPointerCapture(event.pointerId);
      }
      event.preventDefault();
    });
    splitter.addEventListener('pointermove', function (event) {
      if (!dragging) { return; }
      const rect = panelRect();
      if (rect && rect.height > 0) {
        setTopFraction((event.clientY - rect.top) / rect.height);
      }
    });
    const stopDrag = function (event) {
      if (!dragging) { return; }
      dragging = false;
      splitter.classList.remove('dragging');
      if (splitter.releasePointerCapture && event.pointerId !== undefined) {
        try {
          splitter.releasePointerCapture(event.pointerId);
        } catch (error) {
          /* the capture was already released */
        }
      }
    };
    splitter.addEventListener('pointerup', stopDrag);
    splitter.addEventListener('pointercancel', stopDrag);
    splitter.addEventListener('keydown', function (event) {
      if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') { return; }
      setTopFraction(topFraction() + (event.key === 'ArrowDown' ? 0.02 : -0.02));
      event.preventDefault();
    });
  }

  // Horizontal splitter (parameters | SQL editor): the reference's
  // `OnePixelSplitter(false, 0.3f)`. Same pointer + keyboard handling.
  const paramsPane = root.querySelector('.pv-params');
  const hsplitter = node('pvHSplitter');
  let hDragging = false;

  function colsRect() {
    const cols = root.querySelector('.pv-cols');
    return cols ? cols.getBoundingClientRect() : null;
  }
  function setParamsFraction(fraction) {
    if (!paramsPane) { return; }
    const clamped = Math.min(0.7, Math.max(0.15, fraction));
    paramsPane.style.flexBasis = (clamped * 100) + '%';
  }
  function paramsFraction() {
    const rect = colsRect();
    if (!paramsPane || !rect || rect.width <= 0) { return 0.3; }
    return paramsPane.getBoundingClientRect().width / rect.width;
  }

  if (hsplitter) {
    hsplitter.addEventListener('pointerdown', function (event) {
      hDragging = true;
      hsplitter.classList.add('dragging');
      if (hsplitter.setPointerCapture) {
        hsplitter.setPointerCapture(event.pointerId);
      }
      event.preventDefault();
    });
    hsplitter.addEventListener('pointermove', function (event) {
      if (!hDragging) { return; }
      const rect = colsRect();
      if (rect && rect.width > 0) {
        setParamsFraction((event.clientX - rect.left) / rect.width);
      }
    });
    const stopHDrag = function (event) {
      if (!hDragging) { return; }
      hDragging = false;
      hsplitter.classList.remove('dragging');
      if (hsplitter.releasePointerCapture && event.pointerId !== undefined) {
        try {
          hsplitter.releasePointerCapture(event.pointerId);
        } catch (error) {
          /* the capture was already released */
        }
      }
    };
    hsplitter.addEventListener('pointerup', stopHDrag);
    hsplitter.addEventListener('pointercancel', stopHDrag);
    hsplitter.addEventListener('keydown', function (event) {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') { return; }
      setParamsFraction(paramsFraction() + (event.key === 'ArrowRight' ? 0.02 : -0.02));
      event.preventDefault();
    });
  }

  // Narrow-width degradation (W43): the row's own width is the only input, so
  // it is re-measured whenever it changes. `ResizeObserver` covers the mounted
  // dialog, the panel tab and a splitter drag; the window listener is the
  // fallback for a host whose WebView predates the observer (this page has no
  // other resize path, and the standalone dialog's width only changes with the
  // window).
  const topRow = node('pvTopRow');
  if (topRow && typeof ResizeObserver === 'function') {
    const resizeObserver = new ResizeObserver(function () { applyNarrowLayout(); });
    resizeObserver.observe(topRow);
  } else if (typeof window !== 'undefined' && window.addEventListener) {
    window.addEventListener('resize', applyNarrowLayout);
  }

  const stackWrapEl = node('pvStack');
  if (stackWrapEl) {
    stackWrapEl.addEventListener('mouseenter', scheduleStackOpen);
    stackWrapEl.addEventListener('mouseleave', scheduleStackHide);
  }
  const stackCardEl = node('pvStackCard');
  if (stackCardEl) {
    stackCardEl.addEventListener('mouseenter', function () { cancelStackHide(); });
    stackCardEl.addEventListener('mouseleave', scheduleStackHide);
    const copyEl = node('pvStackCopy');
    if (copyEl) {
      copyEl.addEventListener('click', function () {
        if (navigator.clipboard && navigator.clipboard.writeText && stackDigestText) {
          navigator.clipboard.writeText(stackDigestText).then(function () {
            setText(copyEl, L('stackCopied'));
            setTimeout(function () { setText(copyEl, L('stackCopy')); }, 1500);
          }, function () { /* clipboard refused: nothing to fake */ });
        }
      });
    }
  }
  document.addEventListener('keydown', function (event) {
    if (event.key === 'Escape') { hideStackCard(); }
  });

  if (deps.labels) { applyLabels(); }
  applyInputHint();
  applyNarrowLayout();
  updateFooter();

  return {
    /** The mounted element (the tab's host in the panel page). */
    root: root,
    /** Render one `tabs.preview` payload. */
    applyTab: applyTab,
    /** The op sender this mount uses (the panel page's own). */
    post: post,
  };
}

/** The host's language, judged by its own localised labels. */
function pickLang(labels) {
  const values = Object.keys(labels || {});
  for (let i = 0; i < values.length; i++) {
    const value = labels[values[i]];
    if (typeof value === 'string' && /[\u4e00-\u9fff]/.test(value)) { return 'zh'; }
  }
  return 'en';
}

export default mountPreview;