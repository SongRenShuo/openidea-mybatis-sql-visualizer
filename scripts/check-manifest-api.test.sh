#!/usr/bin/env bash
# Self-test for scripts/check-manifest-api.sh.
#
# Usage: bash scripts/check-manifest-api.test.sh
#
# Builds fixture manifests in a temp directory (nothing in the repo is touched)
# and asserts the gate's exit code and message. Case c copies the repository's
# real plugin.toml, so it fails the day someone adds an API 1.16+/1.18 key to
# the real manifest without raising engines.openidea — which is the point.
#
# Exit: 0 when every assertion passes, 1 when any fails.
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gate="$root/scripts/check-manifest-api.sh"

if [[ ! -f "$gate" ]]; then
  echo "fail: gate script missing: $gate" >&2
  exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/mpsv-manifest-api.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0

# check <name> <expected-exit> <manifest> [expected substring of stderr+stdout]
check() {
  local name="$1" want="$2" file="$3" needle="${4:-}" out rc
  out="$(bash "$gate" "$file" 2>&1)"
  rc=$?
  if [[ "$rc" -ne "$want" ]]; then
    echo "fail: $name — exit $rc, want $want"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
    return
  fi
  if [[ -n "$needle" ]] && ! grep -qF -- "$needle" <<< "$out"; then
    echo "fail: $name — output does not contain: $needle"
    sed 's/^/      /' <<< "$out"
    fail=$((fail + 1))
    return
  fi
  echo "pass: $name (exit $rc)"
  pass=$((pass + 1))
}

# a) a 1.18 key below the floor must be red
cat > "$work/a.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.15"

[[contributes.commands]]
id = "x"

[[contributes.dialogs]]
id = "d"
title = "D"
web = "web/d.html"
width = 900
height = 600
TOML
check "a: ^1.15 + dialogs is red" 1 "$work/a.toml" \
  'error: contributes.dialogs needs plugin API 1.18, but engines.openidea is "^1.15"'

# b) the same key at the matching floor is green
cat > "$work/b.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.18"

[[contributes.dialogs]]
id = "d"
title = "D"
web = "web/d.html"
width = 900
height = 600
TOML
check "b: ^1.18 + dialogs is green" 0 "$work/b.toml" "ok (engines.openidea \"^1.18\""

# c) the repository's own manifest, twice: green at the floor it declares, and
#    red when that floor is forced down to ^1.15 — the keys it uses need more.
#    This replaces the earlier "the real manifest has no 1.16+ key" tripwire,
#    which fired for the right reason once the repo moved to 1.18: the case has
#    to describe the manifest as it is now, not as it was when written.
if [[ -f "$root/plugin.toml" ]]; then
  check "c: the real manifest passes at its own floor" 0 "$root/plugin.toml" \
    "ok (engines.openidea"
  sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.15"/' \
    "$root/plugin.toml" > "$work/c15.toml"
  check "c: the real manifest at ^1.15 is red" 1 "$work/c15.toml" \
    'error: contributes.dialogs needs plugin API 1.18'
else
  echo "fail: c: repository plugin.toml not found"
  fail=$((fail + 1))
fi

# d) a 1.16 key at a 1.16 floor is green
cat > "$work/d.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.16"

[[contributes.frames]]
id = "f"
url = "https://example.invalid/"
TOML
check "d: ^1.16 + frames is green" 0 "$work/d.toml" 'floor 1.16'

# e) 1.16 keys under a 1.15 floor are red (the three spellings of that surface)
cat > "$work/e.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.15"

[[contributes.markdownHover]]
provider = "hover"

[[contributes.customEditors]]
id = "bin"

[[contributes.customEditors.files]]
extensions = ["bin"]

[contributes.customEditors.binary]
magic = "00"

[[contributes.frames]]
id = "f"

[[contributes.overlays]]
id = "o"
TOML
check "e: ^1.15 + frames/markdownHover/customEditors.binary/overlays is red" 1 "$work/e.toml" \
  'error: contributes.customEditors.binary needs plugin API 1.16'
out_e="$(bash "$gate" "$work/e.toml" 2>&1)"
for key in contributes.frames contributes.markdownHover contributes.overlays; do
  if grep -qF -- "$key needs plugin API" <<< "$out_e"; then
    echo "pass: e: $key reported (exit 1)"
    pass=$((pass + 1))
  else
    echo "fail: e: $key was not reported"
    fail=$((fail + 1))
  fi
done

# f) an unrecognised engines form warns but does not fail
cat > "$work/f.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "*"

[[contributes.dialogs]]
id = "d"
TOML
check "f: unknown engines form warns, exit 0" 0 "$work/f.toml" "warning: cannot determine the lower bound"

# g) a manifest without engines.openidea is an error, not a pass
cat > "$work/g.toml" <<'TOML'
id = "t"
version = "0.0.1"
TOML
check "g: missing engines.openidea is exit 2" 2 "$work/g.toml" "error: plugin.toml has no engines.openidea"

# h) `>=` spelling yields a floor too
cat > "$work/h.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = ">=1.16"

[[contributes.frames]]
id = "f"
TOML
check "h: >=1.16 + frames is green" 0 "$work/h.toml" 'floor 1.16'

# i) the reverse check, kept as a regression: a manifest that declares a dialog
#    entry at ^1.15 must be red, and the same file with a raised floor green.
#    Without this, case c) alone would pass even if the key detector went blind
#    (nothing to find, so nothing to report). Synthetic on purpose: deriving the
#    fixture from the real manifest ties this test to whatever the repo happens
#    to ship today and breaks the moment the repo moves past it.
cat > "$work/i.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.15"

[[contributes.dialogs]]
id = "sqlv-preview"
title = "SQL Preview"
web = "web/preview.html"
width = 900
height = 600
TOML
check "i: dialogs at ^1.15 is red" 1 "$work/i.toml" \
  'error: contributes.dialogs needs plugin API 1.18'
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.18"/' \
  "$work/i.toml" > "$work/j.toml"
check "j: dialogs at ^1.18 is green" 0 "$work/j.toml" \
  'ok (engines.openidea "^1.18"'

# k) a commented-out higher-version key is not a declaration: this is the
#    natural "park the dialog block until 1.18" move and must stay green.
cat > "$work/k.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.15"   # raised to ^1.18 with the dialog below

# [[contributes.dialogs]]
# id = "sqlv-preview"
# web = "web/preview.html"

[[contributes.commands]]
id = "x"
TOML
check "k: commented-out dialogs stays green" 0 "$work/k.toml" 'floor 1.15, 0 key(s) checked'

# l) package Markdown (1.18) and capability reasons (1.19) are gated too: each
#    is a key the manifest parser rejects below its API, so a floor that lags
#    must fail here rather than in the host's loader.
cat > "$work/l.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.17"
description-file = "description.md"
TOML
check "l: description-file at ^1.17 is red" 1 "$work/l.toml" \
  'error: description-file needs plugin API 1.18'

cat > "$work/m.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.18"

[capabilities.reasons]
"project.read" = "Why the plugin asks for it."
TOML
check "m: capabilities.reasons at ^1.18 is red" 1 "$work/m.toml" \
  'error: capabilities.reasons needs plugin API 1.19'

cat > "$work/n.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.19"
description-file = "description.md"
change-notes-file = "CHANGELOG.md"

[capabilities.reasons]
"project.read" = "Why the plugin asks for it."
TOML
check "n: all three at ^1.19 are green" 0 "$work/n.toml" \
  'floor 1.19, 3 key(s) checked'

# o) API 1.25: plugin-managed document sessions. The section is new in v0.1.62,
#    so a floor of ^1.24 must be red and ^1.25 green.
cat > "$work/o.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.24"

[contributes.documentSessions]
loadAction = "fetch"
closeAction = "release"
TOML
check "o: contributes.documentSessions at ^1.24 is red" 1 "$work/o.toml" \
  'error: contributes.documentSessions needs plugin API 1.25'
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.25"/' \
  "$work/o.toml" > "$work/o25.toml"
check "o: contributes.documentSessions at ^1.25 is green" 0 "$work/o25.toml" \
  'floor 1.25, 1 key(s) checked'

# p) API 1.25: the renderedDoc.context menu id. The generic `contributes.menus`
#    key is 1.15, so only the id makes it a 1.25 declaration.
cat > "$work/p.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.24"

[[contributes.menus]]
menu = "renderedDoc.context"
command = "translate"

[[contributes.menus]]
menu = "editor.context"
command = "preview-sql"
TOML
check "p: menus renderedDoc.context at ^1.24 is red" 1 "$work/p.toml" \
  'error: contributes.menus menu=renderedDoc.context needs plugin API 1.25'
out_p="$(bash "$gate" "$work/p.toml" 2>&1)"
if grep -qF -- 'editor.context' <<< "$out_p"; then
  echo "fail: p: the 1.15 editor.context entry was reported"
  fail=$((fail + 1))
else
  echo "pass: p: the 1.15 editor.context entry stays quiet"
  pass=$((pass + 1))
fi

# q) API 1.25: the rendered-doc provider kind. A provider entry that names only
#    1.15 kinds must stay green, so the rule cannot be "any providers entry".
cat > "$work/q.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.24"

[[contributes.providers]]
kinds = ["line-markers"]
languages = ["xml"]

[[contributes.providers]]
kinds = ["rendered-doc"]
languages = ["java"]
TOML
check "q: providers kind rendered-doc at ^1.24 is red" 1 "$work/q.toml" \
  'error: contributes.providers kind=rendered-doc needs plugin API 1.25'

cat > "$work/r.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.15"

[[contributes.providers]]
kinds = ["line-markers"]
languages = ["xml"]
TOML
check "r: providers with a 1.15 kind stays green" 0 "$work/r.toml" \
  'floor 1.15, 0 key(s) checked'

# s) API 1.26 section keys (all host-gated at needs_api(..., 26) in v0.1.63).
#    `[[screenshots]]` is a top-level array table, not under [contributes].
cat > "$work/s.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.25"

[[screenshots]]
path = "shots/a.png"
alt = "Preview"

[[contributes.urlHandlers]]
hosts = ["example.com"]
command = "open-url"

[[contributes.secretGroups]]
name = "db"
label = "DB"

[[contributes.mergeEditor]]
command = "merge"

[[contributes.caretEffects]]
id = "caret"
web = "web/caret.html"

[[contributes.editorTabTitles]]
patterns = ["*.xml"]
TOML
check "s: 1.26 sections at ^1.25 are red" 1 "$work/s.toml" \
  'error: contributes.caretEffects needs plugin API 1.26'
out_s="$(bash "$gate" "$work/s.toml" 2>&1)"
for key in screenshots contributes.urlHandlers contributes.secretGroups \
           contributes.mergeEditor contributes.caretEffects contributes.editorTabTitles; do
  if grep -qF -- "$key needs plugin API 1.26" <<< "$out_s"; then
    echo "pass: s: $key reported (exit 1)"
    pass=$((pass + 1))
  else
    echo "fail: s: $key was not reported"
    fail=$((fail + 1))
  fi
done
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.26"/' \
  "$work/s.toml" > "$work/s26.toml"
check "s: 1.26 sections at ^1.26 are green" 0 "$work/s26.toml" \
  'floor 1.26, 6 key(s) checked'

# t) API 1.26 field-only additions. A plain statusBar entry stays quiet, so the
#    rule cannot be "any statusBar" — only `when` is 1.26.
cat > "$work/t.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.25"

[contributes.settings]
group = "tools"

[[contributes.statusBar]]
id = "plain"
text = "plain"

[[contributes.statusBar]]
id = "gated"
text = "gated"
when = "workspaceContains:*.xml"

[[contributes.webTabs]]
id = "tab"
title = "Tab"
web = "web/tab.html"
review = true

[[depends]]
id = "other"
apis = ["ping"]
TOML
check "t: 1.26 field additions at ^1.25 are red" 1 "$work/t.toml" \
  'error: contributes.settings.group needs plugin API 1.26'
out_t="$(bash "$gate" "$work/t.toml" 2>&1)"
for key in contributes.settings.group contributes.statusBar.when \
           contributes.webTabs.review depends.apis; do
  if grep -qF -- "$key needs plugin API 1.26" <<< "$out_t"; then
    echo "pass: t: $key reported (exit 1)"
    pass=$((pass + 1))
  else
    echo "fail: t: $key was not reported"
    fail=$((fail + 1))
  fi
done
# `apis` in `[[depends]]` also derives `plugin:<API id>` (^1.27), so the
# green side of this fixture must sit at ^1.27.
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.27"/' \
  "$work/t.toml" > "$work/t27.toml"
check "t: 1.26 field additions (plus plugin:<API id>) at ^1.27 are green" 0 "$work/t27.toml" \
  'floor 1.27, 6 key(s) checked'

# u) API 1.26 menu ids. The `when` clause on the last entry mentions
#    `git.log.context` without declaring that menu — it must not be reported.
cat > "$work/u.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.25"

[[contributes.menus]]
menu = "git.log.context"
command = "x"

[[contributes.menus]]
menu = "changes.context"
command = "x"

[[contributes.menus]]
menu = "git.log.changes.context"
command = "x"

[[contributes.menus]]
menu = "maven.context"
command = "x"

[[contributes.menus]]
menu = "maven.toolbar"
command = "x"

[[contributes.menus]]
menu = "gradle.context"
command = "x"

[[contributes.menus]]
menu = "gradle.toolbar"
command = "x"

[[contributes.menus]]
menu = "editor.context"
when = "git.log.context"
command = "preview-sql"
TOML
check "u: 1.26 menus at ^1.25 are red" 1 "$work/u.toml" \
  'error: contributes.menus menu=git.log.context needs plugin API 1.26'
out_u="$(bash "$gate" "$work/u.toml" 2>&1)"
for menu in git.log.context changes.context git.log.changes.context \
            maven.context maven.toolbar gradle.context gradle.toolbar; do
  if grep -qF -- "contributes.menus menu=$menu needs plugin API 1.26" <<< "$out_u"; then
    echo "pass: u: menu=$menu reported (exit 1)"
    pass=$((pass + 1))
  else
    echo "fail: u: menu=$menu was not reported"
    fail=$((fail + 1))
  fi
done
if grep -qF -- 'contributes.menus: editor.context' <<< "$out_u"; then
  echo "fail: u: the 1.15 editor.context entry was reported"
  fail=$((fail + 1))
else
  echo "pass: u: the 1.15 editor.context entry stays quiet"
  pass=$((pass + 1))
fi
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.26"/' \
  "$work/u.toml" > "$work/u26.toml"
check "u: 1.26 menus at ^1.26 are green" 0 "$work/u26.toml" \
  'floor 1.26, 7 key(s) checked'

# v) API 1.26 activation event and [[exports]] (plugin-to-plugin API).
cat > "$work/v.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.25"
activation = ["on-event:problems-changed-paths"]

[[exports]]
id = "ping"
TOML
check "v: problems-changed-paths and exports at ^1.25 are red" 1 "$work/v.toml" \
  'error: events: problems-changed-paths needs plugin API 1.26'
if grep -qF -- 'exports needs plugin API 1.26' <<< "$(bash "$gate" "$work/v.toml" 2>&1)"; then
  echo "pass: v: exports reported (exit 1)"
  pass=$((pass + 1))
else
  echo "fail: v: exports was not reported"
  fail=$((fail + 1))
fi
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.26"/' \
  "$work/v.toml" > "$work/v26.toml"
check "v: problems-changed-paths and exports at ^1.26 are green" 0 "$work/v26.toml" \
  'floor 1.26, 2 key(s) checked'

# w) API 1.27 keys (v0.1.64 host gates: manifest.rs:491/565, providers.rs:417, versioning.mdx:83).
cat > "$work/w.toml" <<'TOML'
id = "t"
version = "0.0.1"
engines.openidea = "^1.26"
activation = ["on-event:editor-context-changed"]

[capabilities]
optional = ["fs.read:setting:uploadDir"]

[[depends]]
id = "other"
apis = { "other.ping" = "^1.0" }

[[contributes.providers]]
kind = "rename-policy"
TOML
check "w: 1.27 keys at ^1.26 are red" 1 "$work/w.toml" \
  'error: capabilities: fs.read:setting:<key> needs plugin API 1.27'
for key in 'capabilities: fs.read:setting:<key>' 'capabilities: plugin:<API id>' \
           'events: editor-context-changed' 'contributes.providers kind=rename-policy'; do
  if grep -qF -- "error: $key needs plugin API 1.27" <<< "$(bash "$gate" "$work/w.toml" 2>&1)"; then
    echo "pass: w: $key reported (exit 1)"
    pass=$((pass + 1))
  else
    echo "fail: w: $key was not reported"
    fail=$((fail + 1))
  fi
done
sed 's/^[[:space:]]*engines\.openidea[[:space:]]*=.*/engines.openidea = "^1.27"/' \
  "$work/w.toml" > "$work/w27.toml"
check "w: 1.27 keys at ^1.27 are green" 0 "$work/w27.toml" \
  'floor 1.27, 5 key(s) checked'

echo
echo "pass=$pass fail=$fail"
[[ "$fail" -eq 0 ]] || exit 1
