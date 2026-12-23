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
      # The two ways a customEditor declares a binary payload: a `binary` field
      # in the entry, or a `[contributes.customEditors.binary]` sub-table.
      if (sec == "contributes.customEditors.binary") emit(16, "contributes.customEditors.binary")
      next
    }
    # Field form: `binary = …` while inside a customEditors entry or sub-table.
    sec ~ /^contributes\.customEditors(\.|$)/ && /^[ \t]*binary[ \t]*=/ {
      emit(16, "contributes.customEditors.binary")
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
    # API 1.25 adds the `rendered-doc` provider kind next to the 1.15 ones
    # (README:2265). `kinds = [...]` is a list on one line, so the kind name is
    # enough to recognise the entry.
    sec == "contributes.providers" && /rendered-doc/ {
      emit(25, "contributes.providers kind=rendered-doc")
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
