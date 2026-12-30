#!/usr/bin/env bash
# Manifest API gate: refuse a plugin.toml that declares a contributes key newer
# than its own `engines.openidea` floor allows.
#
# Usage: scripts/check-manifest-api.sh [path/to/plugin.toml]
#        (default: <repo>/plugin.toml)
#
# Why this exists when `openidea-plugin check` already reads the manifest: the
# CLI only knows the extension points of *its own* release. An unknown point is
# downgraded to `warning: contributes.dialogs: not supported by this version of
# the IDE; skipped` — harmless-looking. The host, once its release knows the
# point, calls `needs_api("contributes.dialogs", 18)` and a floor below 1.18 is
# a hard error that fails the whole package's activation. So the CLI cannot
# stand in for this check: it is silent exactly in the case we must catch.
#
# Key → required plugin API (maintain here when a new point lands upstream):
#   1.16  contributes.frames
#   1.16  contributes.markdownHover / contributes.markdown_hover
#   1.16  contributes.customEditors *block that contains a `binary` key*
#   1.18  contributes.dialogs
#   1.18  contributes.overlays
#   1.18  description-file / change-notes-file (package Markdown, #6776)
#   1.19  [capabilities.reasons] (#6830)
#   1.20  capabilities: database.schema (Database table menus and schema inspection)
#   1.20  contributes.runConfigTypes (custom Run/Debug configuration forms)
#   1.21  capabilities: code.semantics (language server symbols), run.output (Run /
#         Debug console output), database.query (SQL statements and the data grid)
#   1.21  contributes.projectViewPanes (plugin panes in the Project tool window)
#   1.21  contributes.menus menu=database.source.context / schema.context / column.context
#   1.21  contributes.statusBar, settings `presentation` / `enumOptions` / `when`
#   1.23  contributes.webTabs, contributes.progressBar (keyed web editor tabs, progress bar)
#   1.23  capabilities: build.run (Maven reload/run under build.read)
#   1.24  contributes.projectGenerators, contributes.languageServers
#   1.24  capabilities: project.structure (project-structure.set), agents.limits
#   1.25  contributes.menus menu=renderedDoc.context — host gate: ui_points.rs
#         `needs_api("contributes.menus: renderedDoc.context", 25)` (v0.1.62);
#         plugins/README.md:140 marks the menu id "(API 1.25)"
#   1.25  contributes.providers kind=rendered-doc — host gate: providers.rs
#         `needs_api("contributes.providers: rendered-doc", 25)` (v0.1.62);
#         plugins/README.md:2265 "the opt-in `rendered-doc` provider (API 1.25)"
#   1.25  contributes.documentSessions — plugins/README.md:4117 (v0.1.62) documents
#         the section; the v0.1.61 tree has no such section, so it is a 1.25
#         arrival. Unlike the two above the host registers it as a plain UI point
#         (points.rs:104) with no `needs_api` call, so an older host skips the
#         section with a warning instead of refusing the package — mapped here
#         anyway because a package that leans on it cannot work below 1.25.
#   1.26  contributes.settings.group — host gate: ui_points.rs:1131
#         `needs_api("contributes.settings.group", SETTINGS_GROUP_API)` with
#         SETTINGS_GROUP_API = 26 (ui_points.rs:619); plugins/README.md:591 /
#         :4836 documents `group = "plugins" | "languages" | "tools"`.
#   1.26  screenshots — host gate: manifest.rs:507 `needs_api("`screenshots`", 26)`;
#         plugins/README.md:113 "`[[screenshots]]` (API 1.26) lists up to five pictures".
#         The L-A plan shorthand `contributes.screenshots` is also recognised, but
#         the real manifest key is the top-level `[[screenshots]]` array table.
#   1.26  contributes.urlHandlers — host gate: ui_points.rs:2440
#         `needs_api("contributes.urlHandlers", 26)` (URL_HANDLERS = "urlHandlers",
#         ui_points.rs:153); plugins/README.md:168 / :2448 ("URL handlers (API 1.26)").
#         Each declared host derives a `url.handle:<host>` capability; that
#         capability is never declared directly in [capabilities] (manifest.rs:492).
#   1.26  contributes.secretGroups — host gate: providers.rs:435
#         `needs_api("contributes.secretGroups", 26)`; plugins/README.md:145 / :500.
#   1.26  contributes.mergeEditor — host gate: ui_points.rs:2389
#         `needs_api("contributes.mergeEditor", 26)`; plugins/README.md:167 / :2389.
#   1.26  contributes.caretEffects — host gate: ui_points.rs:1675
#         `needs_api("contributes.caretEffects", 26)`; plugins/README.md:155 / :3989.
#   1.26  contributes.statusBar when — host gate: ui_points.rs:587
#         `needs_api("contributes.statusBar.when", 26)`; plugins/README.md:495.
#         The statusBar section itself is older (1.21); only `when` is 1.26.
#   1.26  contributes.menus menu=git.log.context / changes.context /
#         git.log.changes.context / maven.context / maven.toolbar /
#         gradle.context / gradle.toolbar — host gate: ui_points.rs:365 and :370
#         (BUILD_TOOL_MENUS at :183); plugins/README.md:596, :604, :614.
#   1.26  contributes.editorTabTitles — host gate: providers.rs:278
#         `needs_api("contributes.editorTabTitles", 26)`; plugins/README.md:2686.
#   1.26  contributes.webTabs.review — host gate: ui_points.rs:1852
#         `needs_api("contributes.webTabs.review", 26)`; plugins/README.md:4248.
#   1.26  events / on-event:problems-changed-paths — host gate: manifest.rs:557
#         `needs_api("`on-event:problems-changed-paths`", 26)`; plugins/README.md:2125.
#   1.26  [[depends]] apis / [[exports]] — host gate: manifest.rs:624 / :639
#         at v0.1.64 (declaration side, API 1.26); wit/plugin.wit at v0.1.63 is
#         `package openidea:plugin@1.26.0`.
#   1.27  capabilities: fs.read:setting:<key> — host gate: manifest.rs:491-493
#         `self.needs_api(&format!("capability `{cap}`"), 27)` at v0.1.64
#         (`Capability::FsReadSetting` in capability.rs). Not declared by this
#         plugin: High risk, folder path per-setting approval in Settings.
#   1.27  capabilities: plugin:<API id> — derived from `apis` in `[[depends]]`
#         (manifest.rs:666 `called_apis`), versioning.mdx:83 marks
#         `plugin-apis` + `api-provider` as `^1.27`. Never write it directly
#         under [capabilities]: manifest.rs:499-501 rejects it.
#   1.27  events: editor-context-changed — host gate: manifest.rs:565-567;
#         activation `on-event:editor-context-changed`.
#   1.27  contributes.providers kind=rename-policy — host gate: providers.rs:417
#         `needs_api("contributes.providers: rename-policy", 27)`.
#         Host functions added in 1.27 (set_editor_notice / clear_editor_notice,
#         refresh_inlay_hints, plugin-apis.call) have no manifest section key, so
#         this gate does not judge them.
#         Not mapped (no manifest key, so this gate cannot judge them): the 1.26
#         host-function additions `net.start`, `tasks.begin-detached`,
#         `call-budget.remaining`, `process.program-state` / `approve-program`,
#         `decorations.set-actionable` up to 8 buttons, `project-structure.set-script-libraries`,
#         and `openidea.tab.review` / `openidea.caret.render` JS APIs.
#   1.22–1.25 field-only additions (commands.hidden, ui.pick-at, documentIndexers.filenames,
#         editor.refresh-line-markers, dialogs.modeless, views.set-web-tab-badge,
#         events.input `input-method-changed`, host::set_inline_labels,
#         host::open_review_diff_at, Project::refresh_rendered_docs) do not change a
#         section key and are not judged here.
# Anything else present today (commands, keymaps, menus, views, settings,
# providers, markerIcons, fileIcons, documentIndexers, mcpTools, javaAgents,
# skills, …) is available at 1.15 and is not judged.
#
# Floor parsing: `^1.15`, `~1.15`, `>=1.16`, `>1.15`, `1.15`, `1.15.0` and `v1.15`
# yield the minor number. Any other form (e.g. `*`) is an unknown floor: the
# script prints a warning and does not fail.
#
# Exit codes (stable — the self-test asserts them):
#   0  ok (possibly with a warning about an unrecognised engines form)
#   1  at least one declared key needs a newer plugin API than the floor
#   2  the manifest is unreadable or has no parseable engines.openidea
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
manifest="${1:-$root/plugin.toml}"

if [[ ! -f "$manifest" ]]; then
  echo "error: manifest not found: $manifest" >&2
  exit 2
fi

# --- engines.openidea -------------------------------------------------------
# Accept the dotted key (`engines.openidea = "…"`, what this repo uses) and a
# `[engines]` table with `openidea = "…"` inside it.
engine_value="$(
  awk '
    { line = $0; sub(/#.*/, "", line) }
    line ~ /^[ \t]*$/ { next }
    line ~ /^[ \t]*\[/ {
      sec = line
      gsub(/[][ \t]/, "", sec)
      next
    }
    line ~ /^[ \t]*engines\.openidea[ \t]*=/ {
      sub(/^[^=]*=[ \t]*/, "", line)
      print line
      exit
    }
    sec == "engines" && line ~ /^[ \t]*openidea[ \t]*=/ {
      sub(/^[^=]*=[ \t]*/, "", line)
      print line
      exit
    }
  ' "$manifest"
)"

# Trim whitespace and the surrounding quotes; the message quotes the raw form.
engine_value="$(printf '%s' "$engine_value" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' -e "s/^[\"']//" -e "s/[\"']$//")"

if [[ -z "$engine_value" ]]; then
  echo "error: plugin.toml has no engines.openidea: $manifest" >&2
  exit 2
fi

# Lower bound as a minor number; empty means "unknown".
floor=""
case "$engine_value" in
  '^'1.*|'~'1.*|'='1.*|v1.*|1.*)
    rest="${engine_value#[\^~=]}"
    rest="${rest#v}"
    if [[ "$rest" =~ ^1\.([0-9]+)(\.[0-9]+)?([.+-].*)?$ ]]; then
      floor="${BASH_REMATCH[1]}"
    fi
    ;;
  '>='*|'>'*)
    rest="${engine_value#>}"
    rest="${rest#=}"
    rest="$(printf '%s' "$rest" | sed 's/^[[:space:]]*//')"
    if [[ "$rest" =~ ^1\.([0-9]+)(\.[0-9]+)?([.+-].*)?$ ]]; then
      floor="${BASH_REMATCH[1]}"
    fi
    ;;
esac

# --- declared keys that need a newer API ------------------------------------
# One `version<TAB>key` record per hit; sort -u collapses repeated entries
# (`[[contributes.commands]]` style manifests repeat array tables).
needed="$(
  awk '
    function emit(v, k) { print v "\t" k }
    BEGIN { sec = "" }
    /^[ \t]*#/ { next }
    /^[ \t]*\[/ {
      hdr = $0
      sub(/[ \t]*(#.*)?$/, "", hdr)
      gsub(/^[ \t]*\[\[?/, "", hdr)
      gsub(/\]\]?[ \t]*$/, "", hdr)
      sec = hdr
      if (sec == "contributes.frames")          emit(16, "contributes.frames")
      if (sec == "contributes.markdownHover")   emit(16, "contributes.markdownHover")
      if (sec == "contributes.markdown_hover")  emit(16, "contributes.markdown_hover")
      if (sec == "contributes.dialogs")         emit(18, "contributes.dialogs")
      if (sec == "contributes.overlays")        emit(18, "contributes.overlays")
      if (sec == "capabilities.reasons")        emit(19, "capabilities.reasons")
      if (sec == "contributes.runConfigTypes")  emit(20, "contributes.runConfigTypes")
      if (sec == "contributes.projectViewPanes") emit(21, "contributes.projectViewPanes")
      if (sec == "contributes.webTabs")         emit(23, "contributes.webTabs")
      if (sec == "contributes.progressBar")     emit(23, "contributes.progressBar")
      if (sec == "contributes.projectGenerators") emit(24, "contributes.projectGenerators")
      if (sec == "contributes.languageServers") emit(24, "contributes.languageServers")
      if (sec == "contributes.documentSessions") emit(25, "contributes.documentSessions")
      # API 1.26 section keys (host needs_api(..., 26) at v0.1.63).
      if (sec == "screenshots" || sec == "contributes.screenshots") emit(26, "screenshots")
      if (sec == "contributes.urlHandlers") emit(26, "contributes.urlHandlers")
      if (sec == "contributes.secretGroups") emit(26, "contributes.secretGroups")
      if (sec == "contributes.mergeEditor") emit(26, "contributes.mergeEditor")
      if (sec == "contributes.caretEffects") emit(26, "contributes.caretEffects")
      if (sec == "contributes.editorTabTitles") emit(26, "contributes.editorTabTitles")
      # The two ways a customEditor declares a binary payload: a `binary` field
      # in the entry, or a `[contributes.customEditors.binary]` sub-table.
      if (sec == "contributes.customEditors.binary") emit(16, "contributes.customEditors.binary")
      next
    }
    # Field form: `binary = …` while inside a customEditors entry or sub-table.
    sec ~ /^contributes\.customEditors(\.|$)/ && /^[ \t]*binary[ \t]*=/ {
      emit(16, "contributes.customEditors.binary")
    }
    # API 1.26 field-only additions: `[contributes.settings] group`,
    # `[[contributes.statusBar]] when`, `[[contributes.webTabs]] review`,
    # and `apis` in `[[depends]]`.
    sec == "contributes.settings" && /^[ \t]*group[ \t]*=/ {
      emit(26, "contributes.settings.group")
    }
    sec == "contributes.statusBar" && /^[ \t]*when[ \t]*=/ {
      emit(26, "contributes.statusBar.when")
    }
    sec == "contributes.webTabs" && /^[ \t]*review[ \t]*=/ {
      emit(26, "contributes.webTabs.review")
    }
    sec == "depends" && /^[ \t]*apis[ \t]*=/ {
      emit(26, "depends.apis")
      emit(27, "capabilities: plugin:<API id>")
    }
    sec == "exports" {
      emit(26, "exports")
    }
    # `[[contributes.menus]] menu = "database.table.context"` (1.20). The menu id
    # is what the host gates on, not the generic `contributes.menus` key.
    sec == "contributes.menus" && /database\.table\.context/ {
      emit(20, "contributes.menus menu=database.table.context")
    }
    # API 1.21 adds the three other Database menu levels.
    sec == "contributes.menus" && /database\.source\.context/ {
      emit(21, "contributes.menus menu=database.source.context")
    }
    sec == "contributes.menus" && /database\.schema\.context/ {
      emit(21, "contributes.menus menu=database.schema.context")
    }
    sec == "contributes.menus" && /database\.column\.context/ {
      emit(21, "contributes.menus menu=database.column.context")
    }
    # API 1.25 adds the rendered-documentation right-click menu (README:140).
    sec == "contributes.menus" && /renderedDoc\.context/ {
      emit(25, "contributes.menus menu=renderedDoc.context")
    }
    # API 1.26 adds seven menu ids (ui_points.rs:365/370, BUILD_TOOL_MENUS at :183).
    # Anchor on the `menu =` assignment so a command id or `when` clause that
    # happens to mention one of these strings cannot trigger a false positive.
    sec == "contributes.menus" && /^[ \t]*menu[ \t]*=/ {
      if ($0 ~ /"git\.log\.context"/)          emit(26, "contributes.menus menu=git.log.context")
      if ($0 ~ /"changes\.context"/)           emit(26, "contributes.menus menu=changes.context")
      if ($0 ~ /"git\.log\.changes\.context"/) emit(26, "contributes.menus menu=git.log.changes.context")
      if ($0 ~ /"maven\.context"/)             emit(26, "contributes.menus menu=maven.context")
      if ($0 ~ /"maven\.toolbar"/)             emit(26, "contributes.menus menu=maven.toolbar")
      if ($0 ~ /"gradle\.context"/)            emit(26, "contributes.menus menu=gradle.context")
      if ($0 ~ /"gradle\.toolbar"/)            emit(26, "contributes.menus menu=gradle.toolbar")
    }
    # API 1.26 activation event (manifest.rs:557, plugins/README.md:2125).
    /^[ \t]*(activation|events)[ \t]*=/ && /problems-changed-paths/ {
      emit(26, "events: problems-changed-paths")
    }
    # API 1.27 activation event (manifest.rs:565-567 at v0.1.64).
    /^[ \t]*(activation|events)[ \t]*=/ && /editor-context-changed/ {
      emit(27, "events: editor-context-changed")
    }
    # API 1.25 adds the `rendered-doc` provider kind next to the 1.15 ones
    # (README:2265). `kinds = [...]` is a list on one line, so the kind name is
    # enough to recognise the entry.
    sec == "contributes.providers" && /rendered-doc/ {
      emit(25, "contributes.providers kind=rendered-doc")
    }
    # API 1.27 adds rename-policy (providers.rs:417 at v0.1.64).
    sec == "contributes.providers" && /rename-policy/ {
      emit(27, "contributes.providers kind=rename-policy")
    }
    # Capability token inside `[capabilities]`: `optional = [..., "database.schema"]`
    # needs 1.20 (Database table menus and schema inspection). The host refuses to
    # load a package whose floor is below the API its declared capability needs.
    sec == "capabilities" && /database\.schema/ {
      emit(20, "capabilities: database.schema")
    }
    # The three grants API 1.21 adds. `views.set-badge` is deliberately absent:
    # the docs name it next to these, but `set_view_badge` needs no capability
    # and the `Capability` enum of the SDK has no such variant — declaring it
    # fails the manifest parse instead, which is not this gate. (No apostrophes
    # in this awk program: the whole script is one shell single-quoted string.)
    sec == "capabilities" && /code\.semantics/ { emit(21, "capabilities: code.semantics") }
    sec == "capabilities" && /run\.output/     { emit(21, "capabilities: run.output") }
    sec == "capabilities" && /database\.query/ { emit(21, "capabilities: database.query") }
    # API 1.23/1.24 capability names.
    sec == "capabilities" && /build\.run/      { emit(23, "capabilities: build.run") }
    sec == "capabilities" && /project\.structure/ { emit(24, "capabilities: project.structure") }
    sec == "capabilities" && /agents\.limits/  { emit(24, "capabilities: agents.limits") }
    # API 1.27 capability family (manifest.rs:491-493 at v0.1.64).
    sec == "capabilities" && /fs\.read:setting:/ { emit(27, "capabilities: fs.read:setting:<key>") }
    sec == "contributes" && /projectViewPanes/ { emit(21, "contributes.projectViewPanes") }
    sec == "menus" && /database\.(source|schema|column)\.context/ { emit(21, "contributes.menus: database granular context menus") }
    # Dotted form at the top level of the manifest.
    /^[ \t]*contributes\.frames[ \t]*=/               { emit(16, "contributes.frames") }
    /^[ \t]*contributes\.markdownHover[ \t]*=/        { emit(16, "contributes.markdownHover") }
    /^[ \t]*contributes\.markdown_hover[ \t]*=/       { emit(16, "contributes.markdown_hover") }
    /^[ \t]*contributes\.dialogs[ \t]*=/              { emit(18, "contributes.dialogs") }
    /^[ \t]*contributes\.overlays[ \t]*=/             { emit(18, "contributes.overlays") }
    /^[ \t]*contributes\.webTabs[ \t]*=/              { emit(23, "contributes.webTabs") }
    /^[ \t]*contributes\.progressBar[ \t]*=/          { emit(23, "contributes.progressBar") }
    /^[ \t]*contributes\.projectGenerators[ \t]*=/    { emit(24, "contributes.projectGenerators") }
    /^[ \t]*contributes\.languageServers[ \t]*=/      { emit(24, "contributes.languageServers") }
    /^[ \t]*contributes\.customEditors\..*\.binary[ \t]*=/ { emit(16, "contributes.customEditors.binary") }
    # API 1.26 dotted forms.
    /^[ \t]*screenshots[ \t]*=/                       { emit(26, "screenshots") }
    /^[ \t]*contributes\.screenshots[ \t]*=/          { emit(26, "screenshots") }
    /^[ \t]*contributes\.urlHandlers[ \t]*=/          { emit(26, "contributes.urlHandlers") }
    /^[ \t]*contributes\.secretGroups[ \t]*=/         { emit(26, "contributes.secretGroups") }
    /^[ \t]*contributes\.mergeEditor[ \t]*=/          { emit(26, "contributes.mergeEditor") }
    /^[ \t]*contributes\.caretEffects[ \t]*=/         { emit(26, "contributes.caretEffects") }
    /^[ \t]*contributes\.editorTabTitles[ \t]*=/      { emit(26, "contributes.editorTabTitles") }
    /^[ \t]*contributes\.settings\.group[ \t]*=/      { emit(26, "contributes.settings.group") }
    /^[ \t]*contributes\.statusBar\.when[ \t]*=/      { emit(26, "contributes.statusBar.when") }
    /^[ \t]*contributes\.webTabs\.review[ \t]*=/      { emit(26, "contributes.webTabs.review") }
    /^[ \t]*description-file[ \t]*=/                  { emit(18, "description-file") }
    /^[ \t]*change-notes-file[ \t]*=/                 { emit(18, "change-notes-file") }
    /^[ \t]*capabilities\.reasons[ \t]*=/             { emit(19, "capabilities.reasons") }
  ' "$manifest" | sort -u
)"

if [[ -z "$floor" ]]; then
  echo "warning: cannot determine the lower bound of engines.openidea \"$engine_value\"; API check skipped" >&2
  echo "ok (engines.openidea \"$engine_value\", floor unknown)"
  exit 0
fi

status=0
checked=0
while IFS=$'\t' read -r need key; do
  [[ -z "${need:-}" ]] && continue
  checked=$((checked + 1))
  if [[ "$floor" -lt "$need" ]]; then
    echo "error: $key needs plugin API 1.$need, but engines.openidea is \"$engine_value\"" >&2
    status=1
  fi
done <<< "$needed"

if [[ "$status" -ne 0 ]]; then
  echo "       set engines.openidea to \"^1.<major>.0\" in the same change that adds the key." >&2
  exit 1
fi

echo "ok (engines.openidea \"$engine_value\", floor 1.$floor, $checked key(s) checked)"
exit 0
