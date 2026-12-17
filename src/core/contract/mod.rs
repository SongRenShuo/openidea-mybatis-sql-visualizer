//! U1 render contract (`contracts/render-result.schema.json`) — the port-side
//! adapter.
//!
//! `RenderOutput` (`core::xml`) is the shared result of the XML, annotation,
//! iBatis and wrapper chains; [`render_result_from_xml`] is the *one* pure
//! projection from it onto the contract shape (`ok` / `renderConfidence` /
//! `sql` / `params` / `warnings` / `notes` / `messageKeys` / dollar facts /
//! optional dialect + table / `error`). Do not hand-project `RenderOutput`
//! somewhere else — that is the "change one place, forget the other" shape
//! this contract exists to remove.
//!
//! ## Two confidence axes, never merged
//!
//! - `renderConfidence ∈ {exact, partial, unresolved}` answers "how completely
//!   was this SQL restored"; the adapter **derives** it from the port's own
//!   [`crate::core::xml::Confidence`] (only downgrading, never upgrading).
//! - `dialectConfidence ∈ {EXACT, STRONG, CONSENSUS, FALLBACK}` answers "how
//!   hard was the dialect picked"; the port has no dialect-decision model, so
//!   this axis is `null` — and the field is still emitted, because `null` is
//!   the answer "no evidence", not "default to EXACT".
//!
//! ## `messageKeys` is derived
//!
//! `messageKeys` is always `warnings[].messageKey` de-duplicated, in first-seen
//! order. Nothing else maintains it.
//!
//! ## `${}` facts (`hasDollarRawSegments` / `dollarRawCount`) are different
//! facts
//!
//! JSON Schema cannot say "neither derives the other", so it is stated in the
//! schema descriptions and honoured by where the fields are filled (see
//! [`crate::core::xml::RenderOutput::has_dollar_raw_segments`]):
//!
//! - XML / annotation chains fill only the boolean, from the **parse-phase**
//!   node tree ([`crate::core::xml::render::has_dollar_token`]) — independent
//!   of branch truth and of substitution success, string-literal `${}` counted;
//! - iBatis fills the boolean (some `$x$` rendered a value) and the count
//!   (`$x$` sites, null-dropped ones included);
//! - a bare-SQL chain fills only the count, using [`count_dollar_raw_sites`]
//!   on the input text (string-aware scan).
//!
//! ## What the port cannot carry (documented gaps between port data and shape)
//!
//! - `warnings[].args`: the port's `messageKey`s (`perf.*` and the render
//!   note keys) have **no** MessageFormat placeholders — `core::perf::Finding`
//!   has a structured `detail` JSON, and `core::xml::Note` a free-text
//!   `detail`; neither is an i18n argument, so `args` is always `[]` (never
//!   fabricated by dumping detail into it). `Note.detail` goes to the
//!   free-text `notes[]` instead (it is not a keyed warning).
//! - `warnings[].line`: `core::perf::Finding::range` is a byte range, not a
//!   line; mapping it needs the SQL text, which the adapter does not take, so
//!   `line` is omitted (missing = not line-bound) rather than guessed.
//! - `params[]`: `RenderOutput.params` holds bound values only, so entries are
//!   `{value, type?}` with `type` omitted (the port lost it — "未知就不写").
//!   Unresolved placeholder *sources* (`{source, hint?, unresolved:true}`) are
//!   not in `RenderOutput`; they live in `DetailedRender.params` and stay a
//!   host-shell detail until a caller passes them in.
//! - `error.messageKey`: the port has no `panel.banner.renderFailed` text, so
//!   an `unresolved` result uses the first note's existing key (the actual
//!   reason); only a note-less unresolved falls back to the registered
//!   contract banner key [`ERROR_MESSAGE_KEY_FALLBACK`].

pub mod render;

pub use render::{
    ERROR_CODE_RENDER_UNRESOLVED, ERROR_MESSAGE_KEY_FALLBACK, EXACT, ErrorView, KIND_PERF,
    KIND_RENDER, PARTIAL, RenderContext, RenderParam, RenderResult, SEVERITY_ERROR, SEVERITY_INFO,
    SEVERITY_WARN, UNRESOLVED, Warning, count_dollar_raw_sites, render_result_from_xml,
    render_result_from_xml_json, render_result_to_json,
};
