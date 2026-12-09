// The `sqlv-crud` chooser. The reference offers its statements in a JBPopup
// (type to filter, Enter/double-click to pick) and then shows the SQL in a
// separate non-modal dialog. A declared OpenIDEA dialog is the shell available
// here, so both stages live in it: a filterable list on the left, the chosen
// statement on the right. There is no second modal for picking.
//
// All controls are created from TEMPLATE so this file owns the ids it references
// (scripts/check-web-contract.mjs checks a module against its own source).
//
// Rendering contract for SQL (guarded by the "CRUD SQL highlight wiring" section
// of scripts/check-web-contract.mjs):
//   1. #crudSql and .crud-first are painted only through the shared highlighter's
//      `into` — never `textContent` — so SELECT/INSERT/UPDATE use the same token
//      classes as the preview page. The placeholder for an empty dialog stays
//      plain text: it is a label, not SQL.
//   2. `installStyles` injects the token CSS once per document; the highlighter
//      builds its spans with `textContent`, so no SQL text can become markup.

import { into as highlightInto, installStyles } from './sql-highlight.js';

const TEMPLATE = `
<div class="crud-root">
  <div class="crud-top">
    <input id="crudFilter" type="search" autocomplete="off" spellcheck="false">
    <span id="crudCount"></span>
  </div>
  <div class="crud-split">
    <div class="crud-list" id="crudList"></div>
    <div class="crud-detail">
      <div class="crud-note" id="crudNote"></div>
      <div class="crud-head" id="crudHead"></div>
      <pre class="crud-sql" id="crudSql"></pre>
      <div class="crud-params" id="crudParams"></div>
      <div class="crud-actions">
        <button type="button" id="crudCopy"></button>
        <button type="button" id="crudClose"></button>
      </div>
    </div>
  </div>
</div>
`;

function post(message) {
  if (window.openidea && window.openidea.postMessage) {
    window.openidea.postMessage(JSON.stringify(message));
  }
}

export function mountCrud(root) {
  root.innerHTML = TEMPLATE;
  const doc = root.ownerDocument || document;
  // The token classes are CSS variables supplied by the host, same as preview.
  installStyles(doc);
  const state = { labels: {}, artifact: null, selected: null, filter: '' };

  function $(id) { return root.querySelector('#' + id); }
  function setText(id, text) {
    const node = $(id);
    if (node) node.textContent = text == null ? '' : String(text);
  }
  function candidates() {
    return (state.artifact && state.artifact.candidates) || [];
  }
  function selected() {
    return candidates().find((candidate) => candidate.id === state.selected) || null;
  }
  function firstLine(sql) {
    return String(sql || '').split('\n')[0].trim();
  }

  function renderDetail() {
    const candidate = selected();
    if (!candidate) {
      setText('crudHead', '');
      setText('crudSql', state.labels.empty || 'No statements generated.');
      setText('crudParams', '');
      return;
    }
    const table = (state.artifact && state.artifact.table) || '';
    const dialect = (state.artifact && state.artifact.dialect) || '';
    setText('crudHead', table + ' · ' + candidate.label + ' (' + dialect + ')');
    // `into` clears the node and appends spans built with textContent: the SQL
    // stays selectable/copyable and can never turn into markup.
    if ($('crudSql')) highlightInto($('crudSql'), candidate.sql);
    const params = candidate.params || [];
    setText(
      'crudParams',
      params.length ? (state.labels.params || 'Parameters') + ': ' + params.join(', ') : '',
    );
  }

  function renderList() {
    const list = $('crudList');
    if (!list) return;
    list.textContent = '';
    const needle = state.filter.trim().toLowerCase();
    const all = candidates();
    const shown = needle
      ? all.filter((candidate) =>
          (candidate.id + ' ' + candidate.label + ' ' + candidate.sql).toLowerCase().includes(needle),
        )
      : all;
    setText('crudCount', shown.length + ' / ' + all.length);
    for (const candidate of shown) {
      const item = document.createElement('button');
      item.type = 'button';
      item.className = 'crud-item' + (candidate.id === state.selected ? ' selected' : '');
      const label = document.createElement('span');
      label.className = 'crud-label';
      label.textContent = candidate.label || candidate.id;
      const first = document.createElement('span');
      first.className = 'crud-first';
      highlightInto(first, firstLine(candidate.sql));
      item.appendChild(label);
      item.appendChild(first);
      item.addEventListener('click', function () {
        state.selected = candidate.id;
        post({ op: 'crud-select', id: candidate.id });
        renderList();
        renderDetail();
      });
      list.appendChild(item);
    }
  }

  function apply(message) {
    if (!message || message.op !== 'crud-state') return;
    state.labels = message.labels || {};
    state.artifact = message.artifact || null;
    const wanted = message.selected;
    state.selected = wanted != null ? wanted : (candidates()[0] && candidates()[0].id) || null;
    const filterNode = $('crudFilter');
    if (filterNode) filterNode.placeholder = state.labels.filter || 'Filter statements…';
    setText('crudNote', state.labels.note || 'Select a statement to see its SQL. Type to filter the list.');
    setText('crudCopy', state.labels.copy || 'Copy SQL');
    setText('crudClose', state.labels.close || 'Close');
    renderList();
    renderDetail();
  }

  const filter = $('crudFilter');
  if (filter) {
    filter.addEventListener('input', function () {
      state.filter = filter.value;
      renderList();
    });
  }
  const copy = $('crudCopy');
  if (copy) copy.addEventListener('click', function () { post({ op: 'crud-copy' }); });
  const close = $('crudClose');
  if (close) {
    close.addEventListener('click', function () {
      if (window.openidea && window.openidea.dialog && window.openidea.dialog.close) {
        window.openidea.dialog.close();
      }
    });
  }
  document.addEventListener('keydown', function (event) {
    if (event.key !== 'Escape') return;
    if (state.filter) {
      state.filter = '';
      if (filter) filter.value = '';
      renderList();
      event.preventDefault();
      return;
    }
    // The host's title-bar close uses the same path; Escape is only bound when
    // the dialog bridge exists, never for a plain browser mount.
    if (window.openidea && window.openidea.dialog && window.openidea.dialog.close) {
      window.openidea.dialog.close();
      event.preventDefault();
    }
  });

  if (window.openidea && window.openidea.onMessage) {
    window.openidea.onMessage(function (raw) {
      try {
        apply(JSON.parse(raw));
      } catch (error) { /* a malformed message must not blank the dialog */ }
    });
  }
  if (window.openidea && window.openidea.postMessage) {
    // Reopened dialogs get the retained artifact through this handshake.
    post({ op: 'crud-ready' });
  }

  return { apply: apply };
}

mountCrud(document.body);
