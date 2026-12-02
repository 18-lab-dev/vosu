//! The D2 projector: the single function family every API-facing or logged
//! view of a session document goes through (S13, E5; plan:585-588;
//! ss:297-339). `vosu.osu.internal` is stripped from an [`Audience::Api`]
//! view unconditionally, regardless of any plugin's declared capabilities
//! (ss:331-339). A [`Audience::Plugin`] view instead exposes exactly the
//! subtree(s) its [`InternalGrant`] names, and everything below them (MG) —
//! never a sibling, and never the rest of `internal` from a whole-namespace
//! `field:vosu.osu` requirement.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use super::document::SessionState;
use super::pointer::Pointer;
use super::schema::SchemaRegistry;
use super::value::{StateObject, StateValue, write_document_json};

/// Who a projected view is for: the API v1 surface (`internal` always
/// absent), or a plugin reading through its own ABI grant.
pub enum Audience<'g> {
    Api,
    Plugin(&'g InternalGrant),
}

/// The subtree(s) below a namespace's `x-visibility: "plugins"` key
/// (`vosu.osu.internal` in this freeze) a plugin's manifest `requires`/
/// `optional` named (ss:342-349, MG). Naming a descendant grants exactly
/// that descendant, not its ancestor or siblings; naming the whole
/// namespace (`field:vosu.osu`) grants none of it.
#[derive(Clone, Default, Debug)]
pub struct InternalGrant {
    subtrees: Vec<Pointer>,
}

impl InternalGrant {
    /// No subtree granted: every `internal` descendant reads as absent.
    pub fn none() -> Self {
        Self::default()
    }

    /// Builds a grant from already-resolved internal-subtree pointers (a
    /// plugin's `requires`/`optional` entries naming `field:vosu.osu.internal`
    /// or a descendant, namespace-stripped to the pointer below it).
    pub fn from_subtrees(subtrees: Vec<Pointer>) -> Self {
        Self { subtrees }
    }

    /// Resolves a grant from a plugin's manifest (ss:342-349, MG):
    /// every `requires`/`optional` entry whose `field:` id is
    /// `vosu.osu.internal` or names a pointer below it, namespace-stripped
    /// (`vosu_plugin_api::field_to_pointer`). A whole-namespace
    /// `field:vosu.osu` entry resolves to the root pointer `""`, which does
    /// not start with `/internal`, so it grants nothing here — matching
    /// MG's "a whole-namespace `field:vosu.osu` requirement does not grant
    /// it".
    pub fn from_manifest(manifest: &vosu_plugin_api::PluginManifest) -> Self {
        let subtrees = manifest
            .requires
            .iter()
            .chain(&manifest.optional)
            .filter_map(|cap| Self::internal_pointer(&cap.id))
            .filter_map(|ptr| Pointer::parse(&ptr).ok())
            .collect();
        Self { subtrees }
    }

    /// The state-schema authority shared by resolved catalog disclosures.
    /// Callers must pass only actually resolved optional capability IDs.
    pub fn names_internal_path(capability: &str) -> bool {
        Self::internal_pointer(capability).is_some()
    }

    fn internal_pointer(capability: &str) -> Option<String> {
        vosu_plugin_api::field_to_pointer("vosu.osu", capability)
            .filter(|ptr| ptr == "/internal" || ptr.starts_with("/internal/"))
    }

    /// Whether every token of `subtree` is covered by a granted subtree
    /// (used by [`whole_namespace_requirement_does_not_grant_internal`]-
    /// style callers that already resolved a selector to tokens).
    fn fully_grants<T: AsRef<str>>(&self, path: &[T]) -> bool {
        self.subtrees
            .iter()
            .any(|g| slice_prefix(g.tokens(), path))
    }

    /// Whether some granted subtree is at or below `path` (so a deeper
    /// descendant may still be visible even though `path` itself isn't).
    fn has_granted_descendant<T: AsRef<str>>(&self, path: &[T]) -> bool {
        self.subtrees
            .iter()
            .any(|g| slice_prefix(path, g.tokens()))
    }
}

#[inline]
fn slice_prefix<A: AsRef<str>, B: AsRef<str>>(a: &[A], b: &[B]) -> bool {
    a.len() <= b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.as_ref() == y.as_ref())
}

/// Resolves an [`Audience`] to the grant it reads `internal` through: `None`
/// for `Api` (unconditional strip), `Some` for a plugin's own grant.
fn audience_grant<'g>(audience: &Audience<'g>) -> Option<&'g InternalGrant> {
    match audience {
        Audience::Api => None,
        Audience::Plugin(grant) => Some(grant),
    }
}

enum Visibility {
    /// Not inside, nor an ancestor of, any hidden subtree: keep as-is.
    Visible,
    /// Inside a hidden subtree this audience has no grant for: omit.
    Hidden,
    /// An ancestor of some hidden path, with nothing hidden *at* this
    /// node itself: recurse to find it, but a non-object value here has
    /// no hidden descendant to find, so it is fully visible (P2 fix:
    /// previously conflated with the `hidden_here` case below and
    /// defensively dropped, which made a non-object namespace root panic
    /// through `project_namespace`/`project_document`'s `.expect`).
    RecurseAncestor,
    /// Inside a hidden subtree, searching for a granted descendant
    /// somewhere below: a non-object value here truly has nothing granted
    /// to find, so it stays hidden.
    RecurseGranted,
}

fn visibility<T: AsRef<str>>(
    path: &[T],
    hidden: &[Pointer],
    grant: Option<&InternalGrant>,
) -> Visibility {
    let hidden_here = hidden.iter().any(|h| slice_prefix(h.tokens(), path));
    if !hidden_here {
        let ancestor_of_hidden = hidden.iter().any(|h| slice_prefix(path, h.tokens()));
        return if ancestor_of_hidden {
            Visibility::RecurseAncestor
        } else {
            Visibility::Visible
        };
    }
    match grant {
        None => Visibility::Hidden,
        Some(grant) => {
            if grant.fully_grants(path) {
                Visibility::Visible
            } else if grant.has_granted_descendant(path) {
                Visibility::RecurseGranted
            } else {
                Visibility::Hidden
            }
        }
    }
}

/// Redacts `value` (found at `path`, already pushed onto the working
/// token buffer) for `audience`. `None` means "omit entirely" (the caller
/// drops the key, or reports the selector absent); `Some(Cow::Borrowed)`
/// means no hidden subtree touched this value at all.
fn redact<'a, 'p>(
    value: &'a StateValue,
    path: &mut Vec<&'p str>,
    hidden: &[Pointer],
    grant: Option<&InternalGrant>,
) -> Option<Cow<'a, StateValue>>
where
    'a: 'p,
{
    match visibility(path, hidden, grant) {
        Visibility::Hidden => return None,
        Visibility::Visible => return Some(Cow::Borrowed(value)),
        // Not an object: nothing hidden lives below a scalar or array
        // (D2 only ever marks an object subtree), so an ancestor-only
        // position is fully visible here (P2 fix).
        Visibility::RecurseAncestor if !matches!(value, StateValue::Object(_)) => {
            return Some(Cow::Borrowed(value));
        }
        // Searching for a granted descendant below a hidden subtree: a
        // non-object value has none to find, so it stays hidden.
        Visibility::RecurseGranted if !matches!(value, StateValue::Object(_)) => return None,
        Visibility::RecurseAncestor | Visibility::RecurseGranted => (),
    }
    let StateValue::Object(obj) = value else {
        unreachable!("both non-object Recurse cases returned above")
    };
    redact_object(obj, value, path, hidden, grant)
}

fn redact_object<'a, 'p>(
    obj: &'a StateObject,
    whole: &'a StateValue,
    path: &mut Vec<&'p str>,
    hidden: &[Pointer],
    grant: Option<&InternalGrant>,
) -> Option<Cow<'a, StateValue>>
where
    'a: 'p,
{
    let entries = obj.entries();
    let mut kept: Option<Vec<(Arc<str>, StateValue)>> = None;
    for (idx, (key, child)) in entries.iter().enumerate() {
        path.push(key.as_ref());
        let res = redact(child, path, hidden, grant);
        path.pop();
        match res {
            Some(Cow::Borrowed(b)) => {
                if let Some(k) = &mut kept {
                    k.push((Arc::clone(key), b.clone()));
                }
            }
            Some(Cow::Owned(o)) => {
                let k = kept.get_or_insert_with(|| {
                    let mut v = Vec::with_capacity(entries.len());
                    v.extend(
                        entries[..idx]
                            .iter()
                            .map(|(ek, ev)| (Arc::clone(ek), ev.clone())),
                    );
                    v
                });
                k.push((Arc::clone(key), o));
            }
            None => {
                let _ = kept.get_or_insert_with(|| {
                    let mut v = Vec::with_capacity(entries.len().saturating_sub(1));
                    v.extend(
                        entries[..idx]
                            .iter()
                            .map(|(ek, ev)| (Arc::clone(ek), ev.clone())),
                    );
                    v
                });
            }
        }
    }
    match kept {
        Some(kept) => Some(Cow::Owned(StateValue::Object(Arc::new(StateObject::new(
            kept,
        ))))),
        None => Some(Cow::Borrowed(whole)),
    }
}

pub(super) fn project_value_at<'a>(
    hidden: &[Pointer],
    value: &'a StateValue,
    tokens: &[Box<str>],
    audience: Audience<'_>,
) -> Option<Cow<'a, StateValue>> {
    if hidden.is_empty() {
        return Some(Cow::Borrowed(value));
    }
    let grant = audience_grant(&audience);
    match visibility(tokens, hidden, grant) {
        Visibility::Hidden => None,
        Visibility::Visible => Some(Cow::Borrowed(value)),
        Visibility::RecurseAncestor if !matches!(value, StateValue::Object(_)) => {
            Some(Cow::Borrowed(value))
        }
        Visibility::RecurseGranted if !matches!(value, StateValue::Object(_)) => None,
        Visibility::RecurseAncestor | Visibility::RecurseGranted => {
            let StateValue::Object(obj) = value else {
                unreachable!("both non-object Recurse cases returned above")
            };
            let mut path = Vec::with_capacity(tokens.len() + 4);
            for token in tokens {
                path.push(token.as_ref());
            }
            redact_object(obj, value, &mut path, hidden, grant)
        }
    }
}

/// Projects one namespace's whole value for `audience` (D2). Borrows when
/// the namespace has no hidden subtree at all (every namespace but
/// `vosu.osu`, and `vosu.osu` itself under a full `internal` grant).
pub fn project_namespace<'a>(
    reg: &SchemaRegistry,
    ns: &str,
    v: &'a StateValue,
    audience: Audience<'_>,
) -> Cow<'a, StateValue> {
    let hidden = reg.hidden_subtrees(ns);
    if hidden.is_empty() {
        return Cow::Borrowed(v);
    }
    let grant = audience_grant(&audience);
    let mut path = Vec::new();
    redact(v, &mut path, hidden, grant)
        .expect("a namespace root is never itself a hidden subtree (D2)")
}

/// Projects one pointer read below `ns` for `audience`. `None` is "absent"
/// (`value: null, error: null`): either nothing is published there, or it
/// is hidden and ungranted — the same wire shape either way (MG).
pub fn project_select<'a>(
    reg: &SchemaRegistry,
    s: &'a SessionState,
    ns: &str,
    p: &Pointer,
    audience: Audience<'_>,
) -> Option<Cow<'a, StateValue>> {
    let value = s.get(ns, p)?;
    project_value_at(reg.hidden_subtrees(ns), value, p.tokens(), audience)
}

/// Projects the whole session document (every namespace) for `audience`:
/// `SessionState::api_json`'s source, and every subscription/session-event
/// fan-out's input.
pub fn project_document(
    reg: &SchemaRegistry,
    s: &SessionState,
    audience: Audience<'_>,
) -> Vec<(Arc<str>, StateValue)> {
    let grant = audience_grant(&audience);
    let mut path = Vec::new();
    s.namespace_entries()
        .iter()
        .map(|entry| {
            let hidden = reg.hidden_subtrees(&entry.name);
            if hidden.is_empty() {
                return (Arc::clone(&entry.name), entry.value.clone());
            }
            path.clear();
            let projected = redact(&entry.value, &mut path, hidden, grant)
                .expect("a namespace root is never itself a hidden subtree (D2)");
            (Arc::clone(&entry.name), projected.into_owned())
        })
        .collect()
}

/// A session's API v1 projection, rendered as compact JSON on `Display`/
/// `Debug` (`internal` always stripped) — the shape every debug log must
/// use instead of the raw document (D2, E5).
pub struct Redacted<'a>(pub &'a SessionState, pub &'a SchemaRegistry);

impl fmt::Display for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let doc = project_document(self.1, self.0, Audience::Api);
        let mut out = Vec::new();
        write_document_json(&doc, &mut out);
        f.write_str(&String::from_utf8_lossy(&out))
    }
}

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
