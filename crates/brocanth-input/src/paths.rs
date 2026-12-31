//! A form's dotted names, read as paths (`docs/form-builder.md` §4.4, FB6,
//! FB21).
//!
//! A form names a nested field `address.city` and a row `lines.0.qty`. A
//! flat body reads those as keys with a dot in them, so a struct with a
//! nested field could not read them. [`unflatten`] turns the flat map into
//! the nested value the struct reads:
//!
//! ```
//! use brocanth_input::paths::{unflatten, PathLimits};
//! use zod::{Input, Value};
//!
//! let flat = Input::form("lines.0.qty=2&lines.1.qty=5&address.city=Lyon").value;
//! let tree = unflatten(flat, PathLimits::DEFAULT).unwrap();
//! let Value::Map(fields) = tree else { unreachable!() };
//! assert_eq!(fields[0].0, "lines");
//! assert!(matches!(&fields[0].1, Value::List(rows) if rows.len() == 2));
//! ```
//!
//! It runs on the `ctx.form` path only ([`Entrance::form_input`]), for a
//! urlencoded and a multipart body. It is never inside zod's `Input::form`
//! or `Input::query`: those share one reader with the query string and
//! `ctx.search_params`, and a change there would change how every query
//! string reads (FB21).
//!
//! # The grammar
//!
//! | Name | Answer |
//! |---|---|
//! | a step `0` or `[1-9][0-9]*` after the first | a list index |
//! | any other step, and always the first | a map key |
//! | a name that starts with `_` | chrome: left whole, never split (FB28, FB31) |
//! | a leading zero (`lines.01.qty`), an empty step (`a..b`, `a.`, `.a`) | 400 |
//! | one name both a value and a group (`a=1&a.b=2`) | 400 |
//! | one name both a list and a map (`lines.0.qty=1&lines.x=2`) | 400 |
//! | a leaf named twice (`lines.0.qty=1&lines.0.qty=2`) | a list of the two values, as a repeated flat name is |
//! | one index named by two leaves (`lines.0.qty&lines.0.name`) | one row with both fields |
//! | a gap in the indexes (a removed row) | closed up, in index order (FB34) |
//! | an index alone under what the struct reads as an object (`address.0=x`) | a list: zod refuses it with `wrong_type`, 422, on the field |
//! | more steps than [`PathLimits::depth`] | 413 |
//! | an index at or past [`PathLimits::index`] | 413 |
//! | more pairs than [`PathLimits::keys`] | 413 |
//!
//! The caps are the body's, not the struct's: `lines.999999999.qty` must
//! not allocate a billion rows, whatever the struct says. A row count past
//! the struct's `#[list(max)]` is a rule, and zod refuses it with a 422 the
//! person can act on.
//!
//! [`Entrance::form_input`]: crate::Entrance::form_input

use std::collections::BTreeMap;
use std::fmt;

use zod::Value;

/// The caps a form's names are read under. Each is a setting of the
/// entrance ([`Entrance::with_paths`](crate::Entrance::with_paths)).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PathLimits {
    /// The most steps in one name: `lines.0.qty` has 3.
    pub depth: usize,
    /// The first index refused: a name may say `lines.999`, not
    /// `lines.1000`.
    pub index: usize,
    /// The most `name=value` pairs in one body, chrome included.
    pub keys: usize,
}

impl PathLimits {
    /// What a caller gets when it does not say (FB53).
    ///
    /// * `depth`, 8. `order.lines.0.parts.0.qty` is 6; a form drawn from
    ///   structs nests a few levels, not dozens.
    /// * `index`, 1000. Django's formsets cap at 1000 forms
    ///   (`absolute_max`); a page with a thousand rows is a bulk import,
    ///   not a form.
    /// * `keys`, 1000. PHP's `max_input_vars` and Django's
    ///   `DATA_UPLOAD_MAX_NUMBER_FIELDS` are both 1000: a real form is far
    ///   under it, and it bounds the work a forged body costs.
    pub const DEFAULT: PathLimits = PathLimits {
        depth: 8,
        index: 1000,
        keys: 1000,
    };
}

impl Default for PathLimits {
    fn default() -> PathLimits {
        PathLimits::DEFAULT
    }
}

/// A name the entrance cannot read as a path. A form the framework draws
/// never sends one: each is a forged or broken body.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fault {
    /// A step is empty: `a..b`, `a.`, `.a`.
    EmptyStep(String),
    /// An index with a leading zero: `lines.01.qty`. `01` and `1` would
    /// name one row twice.
    LeadingZero(String),
    /// One name is both a value and a group (`a=1&a.b=2`), or both a list
    /// and a map (`lines.0.qty=1&lines.x=2`).
    Conflict(String),
    /// A name has more steps than [`PathLimits::depth`].
    TooDeep {
        /// The name, cut to 80 characters.
        name: String,
        /// The cap.
        limit: usize,
    },
    /// An index at or past [`PathLimits::index`].
    IndexTooLarge {
        /// The name, cut to 80 characters.
        name: String,
        /// The cap: the first index refused.
        limit: usize,
    },
    /// More pairs than [`PathLimits::keys`].
    TooManyKeys {
        /// What arrived.
        count: usize,
        /// The cap.
        limit: usize,
    },
}

impl Fault {
    /// 413 for a body over a cap, 400 for a name no form draws.
    pub const fn status(&self) -> u16 {
        match self {
            Fault::TooDeep { .. } | Fault::IndexTooLarge { .. } | Fault::TooManyKeys { .. } => 413,
            Fault::EmptyStep(_) | Fault::LeadingZero(_) | Fault::Conflict(_) => 400,
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::EmptyStep(name) => write!(
                f,
                "`{name}` has an empty step\nhelp: join the steps of a name with one dot, \
                 as `address.city`"
            ),
            Fault::LeadingZero(name) => write!(
                f,
                "`{name}` has an index with a leading zero\nhelp: write an index as \
                 `0`, `1`, `12`, never `01`"
            ),
            Fault::Conflict(name) => write!(
                f,
                "`{name}` names a value and a group at one place, or a list and a map\n\
                 help: send each name once in one shape: `a.b` and `a.c`, or `a.0` and `a.1`"
            ),
            Fault::TooDeep { name, limit } => write!(
                f,
                "`{name}` has more than {limit} steps\nhelp: a form nests a few levels; \
                 raise `PathLimits::depth` if a real form needs more"
            ),
            Fault::IndexTooLarge { name, limit } => write!(
                f,
                "`{name}` has an index of {limit} or more\nhelp: a form has fewer than \
                 {limit} rows; raise `PathLimits::index` if a real form needs more"
            ),
            Fault::TooManyKeys { count, limit } => write!(
                f,
                "the body has {count} fields, more than {limit}\nhelp: send fewer fields, \
                 or raise `PathLimits::keys` if a real form needs more"
            ),
        }
    }
}

impl std::error::Error for Fault {}

/// How many `name=value` pairs a urlencoded body holds, counted before a
/// byte of it is decoded.
pub(crate) fn pairs_in(body: &str) -> usize {
    body.split('&').filter(|pair| !pair.is_empty()).count()
}

/// How many pairs a flat map holds: a repeated name counts once per value.
fn pairs_of(fields: &[(String, Value)]) -> usize {
    fields
        .iter()
        .map(|(_, value)| match value {
            Value::List(items) => items.len().max(1),
            _ => 1,
        })
        .sum()
}

/// One place of the tree being built.
enum Tree {
    Leaf(Value),
    Map(Vec<(String, Tree)>),
    List(BTreeMap<usize, Tree>),
}

impl Tree {
    fn value(self) -> Value {
        match self {
            Tree::Leaf(value) => value,
            Tree::Map(fields) => Value::Map(
                fields
                    .into_iter()
                    .map(|(name, tree)| (name, tree.value()))
                    .collect(),
            ),
            // In index order: a gap closes up (FB34).
            Tree::List(items) => Value::List(items.into_values().map(Tree::value).collect()),
        }
    }
}

/// One step of a name: a map key or a list index.
#[derive(Clone, Copy)]
enum Step<'n> {
    Key(&'n str),
    At(usize),
}

/// The flat map of a form, its dotted names read as paths.
///
/// A name with no dot, and a name that starts with `_` (the form's
/// chrome), stays a key of the top map as it arrived. Any other value
/// that is not a map comes back unchanged.
///
/// # Errors
///
/// A [`Fault`]: a name no form draws (400) or a body over a cap (413).
pub fn unflatten(value: Value, limits: PathLimits) -> Result<Value, Fault> {
    let Value::Map(fields) = value else {
        return Ok(value);
    };
    let count = pairs_of(&fields);
    if count > limits.keys {
        return Err(Fault::TooManyKeys {
            count,
            limit: limits.keys,
        });
    }
    let mut root: Vec<(String, Tree)> = Vec::with_capacity(fields.len());
    for (name, value) in fields {
        if name.starts_with('_') || !name.contains('.') {
            put_key(&mut root, &name, Tree::Leaf(value), &name)?;
            continue;
        }
        let steps = steps(&name, limits)?;
        insert(&mut root, &steps, value, &name)?;
    }
    Ok(Tree::Map(root).value())
}

/// The steps of a dotted name, checked against the grammar and the caps.
fn steps(name: &str, limits: PathLimits) -> Result<Vec<Step<'_>>, Fault> {
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() > limits.depth {
        return Err(Fault::TooDeep {
            name: cut(name),
            limit: limits.depth,
        });
    }
    let mut out = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return Err(Fault::EmptyStep(cut(name)));
        }
        // The first step is a field of the struct: a key, whatever it holds.
        if i == 0 || !part.bytes().all(|b| b.is_ascii_digit()) {
            out.push(Step::Key(part));
            continue;
        }
        if part.len() > 1 && part.starts_with('0') {
            return Err(Fault::LeadingZero(cut(name)));
        }
        match part.parse::<usize>() {
            Ok(at) if at < limits.index => out.push(Step::At(at)),
            _ => {
                return Err(Fault::IndexTooLarge {
                    name: cut(name),
                    limit: limits.index,
                })
            }
        }
    }
    Ok(out)
}

/// Put `value` at `steps` under the top map.
fn insert(
    root: &mut Vec<(String, Tree)>,
    steps: &[Step<'_>],
    value: Value,
    name: &str,
) -> Result<(), Fault> {
    let Some((Step::Key(first), rest)) = steps.split_first() else {
        unreachable!("the first step is a key");
    };
    let mut here = child_of_map(root, first, rest[0], name)?;
    for (i, step) in rest.iter().enumerate() {
        let last = i + 1 == rest.len();
        if last {
            return put(here, *step, Tree::Leaf(value), name);
        }
        here = child(here, *step, rest[i + 1], name)?;
    }
    unreachable!("a dotted name has a last step")
}

/// The container a step leads to, made the shape the next step needs.
fn child<'t>(
    here: &'t mut Tree,
    step: Step<'_>,
    next: Step<'_>,
    name: &str,
) -> Result<&'t mut Tree, Fault> {
    match (here, step) {
        (Tree::Map(fields), Step::Key(key)) => child_of_map(fields, key, next, name),
        (Tree::List(items), Step::At(at)) => {
            let slot = items.entry(at).or_insert_with(|| empty(next));
            same_shape(slot, next, name)?;
            Ok(slot)
        }
        _ => Err(Fault::Conflict(cut(name))),
    }
}

fn child_of_map<'t>(
    fields: &'t mut Vec<(String, Tree)>,
    key: &str,
    next: Step<'_>,
    name: &str,
) -> Result<&'t mut Tree, Fault> {
    let at = match fields.iter().position(|(k, _)| k == key) {
        Some(at) => at,
        None => {
            fields.push((key.to_string(), empty(next)));
            fields.len() - 1
        }
    };
    let slot = &mut fields[at].1;
    same_shape(slot, next, name)?;
    Ok(slot)
}

/// An empty container of the shape `next` reads.
fn empty(next: Step<'_>) -> Tree {
    match next {
        Step::Key(_) => Tree::Map(Vec::new()),
        Step::At(_) => Tree::List(BTreeMap::new()),
    }
}

/// A place already holds the shape the next step reads, or the body names
/// one place two ways.
fn same_shape(slot: &Tree, next: Step<'_>, name: &str) -> Result<(), Fault> {
    match (slot, next) {
        (Tree::Map(_), Step::Key(_)) | (Tree::List(_), Step::At(_)) => Ok(()),
        _ => Err(Fault::Conflict(cut(name))),
    }
}

/// Put a leaf at the last step.
fn put(here: &mut Tree, step: Step<'_>, leaf: Tree, name: &str) -> Result<(), Fault> {
    match (here, step) {
        (Tree::Map(fields), Step::Key(key)) => put_key(fields, key, leaf, name),
        (Tree::List(items), Step::At(at)) => match items.get_mut(&at) {
            None => {
                items.insert(at, leaf);
                Ok(())
            }
            Some(held) => merge(held, leaf, name),
        },
        _ => Err(Fault::Conflict(cut(name))),
    }
}

fn put_key(
    fields: &mut Vec<(String, Tree)>,
    key: &str,
    leaf: Tree,
    name: &str,
) -> Result<(), Fault> {
    match fields.iter_mut().find(|(k, _)| k == key) {
        None => {
            fields.push((key.to_string(), leaf));
            Ok(())
        }
        Some((_, held)) => merge(held, leaf, name),
    }
}

/// A leaf named twice is a list of its values, as a repeated flat name
/// is; a leaf where a group is, or a group where a leaf is, is a conflict.
fn merge(held: &mut Tree, leaf: Tree, name: &str) -> Result<(), Fault> {
    let (Tree::Leaf(old), Tree::Leaf(new)) = (&mut *held, leaf) else {
        return Err(Fault::Conflict(cut(name)));
    };
    let mut items = match std::mem::replace(old, Value::Null) {
        Value::List(items) => items,
        one => vec![one],
    };
    match new {
        Value::List(more) => items.extend(more),
        one => items.push(one),
    }
    *old = Value::List(items);
    Ok(())
}

/// A name echoed in a message, cut to 80 characters.
fn cut(name: &str) -> String {
    match name.char_indices().nth(80) {
        Some((at, _)) => format!("{}…", &name[..at]),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zod::Input;

    fn read(body: &str) -> Result<Value, Fault> {
        unflatten(Input::form(body).value, PathLimits::DEFAULT)
    }

    fn text(s: &str) -> Value {
        Value::Text(s.to_string())
    }

    fn map(fields: &[(&str, Value)]) -> Value {
        Value::Map(
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    }

    #[test]
    fn a_flat_body_comes_back_as_it_arrived() {
        let body = "handle=ada&topics=news&topics=offers&empty=";
        assert_eq!(read(body).unwrap(), Input::form(body).value);
    }

    #[test]
    fn a_dot_is_a_nested_field_and_a_number_is_a_row() {
        let tree = read("address.city=Lyon&lines.0.qty=2&lines.1.qty=5").unwrap();
        assert_eq!(
            tree,
            map(&[
                ("address", map(&[("city", text("Lyon"))])),
                (
                    "lines",
                    Value::List(vec![map(&[("qty", text("2"))]), map(&[("qty", text("5"))])])
                ),
            ])
        );
    }

    #[test]
    fn a_gap_closes_up_in_index_order() {
        let tree = read("lines.7.qty=c&lines.0.qty=a&lines.3.qty=b").unwrap();
        let rows = map(&[(
            "lines",
            Value::List(vec![
                map(&[("qty", text("a"))]),
                map(&[("qty", text("b"))]),
                map(&[("qty", text("c"))]),
            ]),
        )]);
        assert_eq!(tree, rows);
    }

    #[test]
    fn two_leaves_of_one_index_are_one_row() {
        let tree = read("lines.0.qty=2&lines.0.name=pen").unwrap();
        assert_eq!(
            tree,
            map(&[(
                "lines",
                Value::List(vec![map(&[("qty", text("2")), ("name", text("pen"))])])
            )])
        );
    }

    #[test]
    fn a_leaf_named_twice_is_a_list_of_its_values() {
        let tree = read("lines.0.qty=1&lines.0.qty=2").unwrap();
        assert_eq!(
            tree,
            map(&[(
                "lines",
                Value::List(vec![map(&[(
                    "qty",
                    Value::List(vec![text("1"), text("2")])
                )])])
            )])
        );
    }

    #[test]
    fn a_leading_zero_and_an_empty_step_are_400() {
        for body in ["lines.01.qty=1", "a..b=1", "a.=1", ".a=1"] {
            let fault = read(body).unwrap_err();
            assert_eq!(fault.status(), 400, "{body}: {fault}");
        }
        assert!(matches!(read("lines.01.qty=1"), Err(Fault::LeadingZero(_))));
        assert!(matches!(read("a..b=1"), Err(Fault::EmptyStep(_))));
    }

    #[test]
    fn a_name_that_is_both_a_leaf_and_a_map_is_400_in_either_order() {
        for body in ["a=1&a.b=2", "a.b=2&a=1", "lines.0=1&lines.0.qty=2"] {
            assert!(matches!(read(body), Err(Fault::Conflict(_))), "{body}");
        }
    }

    #[test]
    fn a_name_that_is_both_a_list_and_a_map_is_400() {
        for body in ["lines.0.qty=1&lines.x=2", "address.city=a&address.0=b"] {
            let fault = read(body).unwrap_err();
            assert!(matches!(fault, Fault::Conflict(_)), "{body}");
            assert_eq!(fault.status(), 400);
        }
    }

    #[test]
    fn an_index_alone_under_an_object_is_a_list_for_zod_to_refuse() {
        // The entrance does not know the struct: `address.0` is a list, and
        // a struct that reads `address` as an object refuses it (422).
        let tree = read("address.0=x").unwrap();
        assert_eq!(tree, map(&[("address", Value::List(vec![text("x")]))]));
    }

    #[test]
    fn the_first_step_is_a_key_even_when_it_is_a_number() {
        let tree = read("0.a=1").unwrap();
        assert_eq!(tree, map(&[("0", map(&[("a", text("1"))]))]));
    }

    #[test]
    fn the_chrome_is_never_split() {
        let tree = read("_upload:lines.0.photo=t&_csrf_token=x").unwrap();
        assert_eq!(
            tree,
            map(&[
                ("_upload:lines.0.photo", text("t")),
                ("_csrf_token", text("x"))
            ])
        );
    }

    #[test]
    fn a_kept_marker_inside_a_row_moves_with_its_row() {
        let tree = read("lines.4.qty=1&lines.4._kept=1").unwrap();
        assert_eq!(
            tree,
            map(&[(
                "lines",
                Value::List(vec![map(&[("qty", text("1")), ("_kept", text("1"))])])
            )])
        );
    }

    #[test]
    fn the_caps_answer_413() {
        let deep = "a.b.c.d.e.f.g.h.i=1";
        assert!(read("a.b.c.d.e.f.g.h=1").is_ok(), "8 steps is the cap");
        assert!(matches!(read(deep), Err(Fault::TooDeep { limit: 8, .. })));

        assert!(read("lines.999.qty=1").is_ok());
        for body in ["lines.1000.qty=1", "lines.999999999999999999999999.qty=1"] {
            let fault = read(body).unwrap_err();
            assert!(
                matches!(fault, Fault::IndexTooLarge { limit: 1000, .. }),
                "{body}"
            );
            assert_eq!(fault.status(), 413);
        }

        let many: Vec<String> = (0..1001).map(|i| format!("k{i}=1")).collect();
        let fault = read(&many.join("&")).unwrap_err();
        assert_eq!(
            fault,
            Fault::TooManyKeys {
                count: 1001,
                limit: 1000
            }
        );
        assert_eq!(fault.status(), 413);

        let repeated = vec!["a=1"; 1001].join("&");
        assert!(
            matches!(read(&repeated), Err(Fault::TooManyKeys { .. })),
            "a repeated name counts once per value"
        );
    }

    #[test]
    fn the_caps_are_settings() {
        let tight = PathLimits {
            depth: 2,
            index: 3,
            keys: 2,
        };
        let flat = |body: &str| unflatten(Input::form(body).value, tight);
        assert!(matches!(flat("a.b.c=1"), Err(Fault::TooDeep { .. })));
        assert!(matches!(flat("a.3=1"), Err(Fault::IndexTooLarge { .. })));
        assert!(matches!(
            flat("a=1&b=2&c=3"),
            Err(Fault::TooManyKeys { .. })
        ));
    }

    #[test]
    fn every_fault_says_what_to_do() {
        let all = [
            Fault::EmptyStep("a..b".into()),
            Fault::LeadingZero("a.01".into()),
            Fault::Conflict("a".into()),
            Fault::TooDeep {
                name: "a".into(),
                limit: 8,
            },
            Fault::IndexTooLarge {
                name: "a.1000".into(),
                limit: 1000,
            },
            Fault::TooManyKeys {
                count: 2000,
                limit: 1000,
            },
        ];
        for fault in all {
            assert_eq!(fault.to_string().matches("\nhelp: ").count(), 1, "{fault}");
        }
    }

    #[test]
    fn a_long_name_is_cut_in_the_message() {
        let name = format!("{}..x", "a".repeat(500));
        let Err(Fault::EmptyStep(echoed)) = read(&format!("{name}=1")) else {
            panic!("an empty step");
        };
        assert!(echoed.chars().count() <= 81);
    }
}
