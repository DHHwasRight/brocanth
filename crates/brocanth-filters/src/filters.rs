//! The declaration, the parse, and what a request asked for.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use brocanth_pagination::{query, Direction, Keyset};
use brocanth_policy::{Column, CompileError, Condition, Dialect, Entity, Pred, Value};

/// The query-string key of the sort: `sort=title`, `sort=-created_at`.
pub const SORT: &str = "sort";

/// The most values one filter takes: `id__in=1,2,…` or `status=a&status=b…`.
///
/// Each value is a bind, and PostgreSQL refuses a statement with more than
/// 65535. Without a cap, one long query string fails every list query with a
/// 500. A form never sends this many.
pub const MAX_VALUES: usize = 100;

/// A filter's or a sort's name in the query string: a literal, or text
/// built at run time (a column per value of the data).
pub type Name = Cow<'static, str>;

/// The words a [`Kind::Choice`] filter takes: a literal list, or one built
/// at run time from the data. Cheap to clone.
///
/// ```
/// use brocanth_filters::Choices;
/// let fixed = Choices::from(&["draft", "published"]);
/// let built = Choices::from(vec!["north-1".to_string()]);
/// assert!(fixed.contains("draft"));
/// assert_eq!(built.iter().collect::<Vec<_>>(), ["north-1"]);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choices(Arc<[Name]>);

impl Choices {
    /// The words, in order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|w| w.as_ref())
    }

    /// Whether `word` is one of them.
    pub fn contains(&self, word: &str) -> bool {
        self.iter().any(|w| w == word)
    }

    /// How many words there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there is no word.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<&'static [&'static str]> for Choices {
    fn from(words: &'static [&'static str]) -> Self {
        Choices(words.iter().map(|w| Cow::Borrowed(*w)).collect())
    }
}

impl<const N: usize> From<&'static [&'static str; N]> for Choices {
    fn from(words: &'static [&'static str; N]) -> Self {
        Choices::from(&words[..])
    }
}

impl From<Vec<String>> for Choices {
    fn from(words: Vec<String>) -> Self {
        Choices(words.into_iter().map(Cow::Owned).collect())
    }
}

impl From<Vec<&'static str>> for Choices {
    fn from(words: Vec<&'static str>) -> Self {
        Choices(words.into_iter().map(Cow::Borrowed).collect())
    }
}

impl FromIterator<String> for Choices {
    fn from_iter<I: IntoIterator<Item = String>>(words: I) -> Self {
        Choices(words.into_iter().map(Cow::Owned).collect())
    }
}

/// What a filter's value is parsed into before it becomes a bind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A whole number.
    Int,
    /// A number with a fraction.
    Float,
    /// `true`, `false`, `1`, `0`, `on`, `off`, `yes`, `no`.
    Bool,
    /// Any text.
    Text,
    /// One of a list of words: a status, a role.
    Choice(Choices),
    /// A day, `2026-12-29`, read in UTC, over a `timestamptz` column.
    ///
    /// The value names the whole day, so each lookup compares with the
    /// day's span: `__ge` and `__le` keep the day, `__gt` and `__lt` leave
    /// it out. `at__ge=2026-12-01&at__le=2026-12-31` is all of December.
    Date,
    /// A moment, `2026-12-29T14:30` (the value of `<input
    /// type="datetime-local">`) or `2026-12-29T14:30:15`, read in UTC, over
    /// a `timestamptz` column.
    ///
    /// The value names its whole minute (or second), with the lookups of
    /// [`Kind::Date`]: `__le=…T14:30` keeps 14:30:59.
    DateTime,
    /// A day, `2026-12-29`, over a SQL `date` column.
    ///
    /// The value binds as a `date` ([`Value::Date`]), so the comparison is
    /// day with day and no time zone plays a part (docs/tanstack.md T123).
    /// The lookups, the input and the refusals are those of [`Kind::Date`]:
    /// `__ge` and `__le` keep their day, `__gt` and `__lt` leave it out.
    ///
    /// Declare the kind the column has. [`Kind::Date`] on a `date` column,
    /// or this kind on a `timestamptz`, makes PostgreSQL cast one side in
    /// the session's `TimeZone`, and the rows kept then depend on it.
    SqlDate,
}

impl Kind {
    fn describe(&self) -> String {
        match self {
            Kind::Int => "a whole number".to_string(),
            Kind::Float => "a number".to_string(),
            Kind::Bool => "true or false".to_string(),
            Kind::Text => "text".to_string(),
            Kind::Choice(words) => {
                format!("one of {}", words.iter().collect::<Vec<_>>().join(", "))
            }
            Kind::Date | Kind::SqlDate => "a date, `YYYY-MM-DD`".to_string(),
            Kind::DateTime => {
                "a date and time in UTC, `YYYY-MM-DDTHH:MM` or `YYYY-MM-DDTHH:MM:SS`".to_string()
            }
        }
    }

    /// Whether the value names a span of time: a day, a minute, a second.
    /// The filter form draws it as a range, from and to.
    pub fn is_time(&self) -> bool {
        matches!(self, Kind::Date | Kind::DateTime | Kind::SqlDate)
    }

    fn parse(&self, raw: &str) -> Option<Value> {
        match self {
            Kind::Int => raw.trim().parse::<i64>().ok().map(Value::Int),
            Kind::Float => raw
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .map(Value::Float),
            Kind::Bool => match raw.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "on" | "yes" => Some(Value::Bool(true)),
                "false" | "0" | "off" | "no" => Some(Value::Bool(false)),
                _ => None,
            },
            // PostgreSQL refuses a NUL byte in text (SQLSTATE 22021): a
            // decoded `%00` is a value of the wrong kind, a 400, not a 500.
            Kind::Text => Some(raw)
                .filter(|raw| !raw.contains('\0'))
                .map(|raw| Value::Text(raw.to_string())),
            Kind::Choice(words) => words
                .iter()
                .find(|word| *word == raw)
                .map(|word| Value::Text(word.to_string())),
            // The start of the span. Only a declaration that allows `=`,
            // `ne` or `in` with `only` reads it: the default lookups compare
            // with the span (`Kind::span`).
            Kind::Date | Kind::DateTime => {
                self.span(raw).map(|(start, _)| Value::Timestamptz(start))
            }
            // A `date` holds the day itself: each lookup compares with it.
            Kind::SqlDate => day(raw.trim())
                .and_then(|days| i32::try_from(days).ok())
                .map(Value::Date),
        }
    }

    /// The span a time value names, as microseconds since 1970-01-01 UTC:
    /// its start, and the start of the next day, minute or second. `None`
    /// for a value that is not of this kind, and for a kind that is not a
    /// time ([`Kind::is_time`]). A [`Kind::SqlDate`] names its day here
    /// as [`Kind::Date`] does, but [`Filters`] binds it as a `date`, not as
    /// this span.
    ///
    /// Public for a reader of the same keys that is not [`Filters`]: the
    /// admin's list reads `__ge` and `__le` with this calendar and these
    /// spans (docs/tanstack.md T119).
    ///
    /// ```
    /// use brocanth_filters::Kind;
    /// const DAY: i64 = 86_400_000_000;
    /// assert_eq!(Kind::Date.span("1970-01-02"), Some((DAY, 2 * DAY)));
    /// assert_eq!(Kind::Date.span("1970-02-30"), None);
    /// ```
    pub fn span(&self, raw: &str) -> Option<(i64, i64)> {
        const SECOND: i64 = 1_000_000;
        let raw = raw.trim();
        match self {
            Kind::Date | Kind::SqlDate => {
                let start = day(raw)? * 86_400 * SECOND;
                Some((start, start + 86_400 * SECOND))
            }
            Kind::DateTime => {
                let (date, time) = raw.split_once('T')?;
                let (clock, step) = match time.len() {
                    5 => (format!("{time}:00"), 60),
                    8 => (time.to_string(), 1),
                    _ => return None,
                };
                let b = clock.as_bytes();
                if b[2] != b':' || b[5] != b':' {
                    return None;
                }
                let hour = digits(&clock[0..2])?;
                let minute = digits(&clock[3..5])?;
                let second = digits(&clock[6..8])?;
                if hour > 23 || minute > 59 || second > 59 {
                    return None;
                }
                let seconds = day(date)? * 86_400 + hour * 3_600 + minute * 60 + second;
                Some((seconds * SECOND, (seconds + step) * SECOND))
            }
            _ => None,
        }
    }

    /// The lookups a kind allows when the declaration names none.
    fn lookups(&self) -> &'static [Lookup] {
        use Lookup::*;
        match self {
            Kind::Int | Kind::Float => &[Eq, Ne, Lt, Le, Gt, Ge, In],
            Kind::Bool => &[Eq],
            Kind::Text | Kind::Choice(_) => &[Eq, Ne, In],
            // No `=`: a day is a range, and `ge` with `le` of one day says
            // it. No `in`: a list of days is a list of ranges.
            Kind::Date | Kind::DateTime | Kind::SqlDate => &[Lt, Le, Gt, Ge],
        }
    }
}

/// `YYYY-MM-DD`, a real day of the years 0001 to 9999, as days since
/// 1970-01-01.
fn day(raw: &str) -> Option<i64> {
    let b = raw.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = digits(&raw[0..4])?;
    let month = digits(&raw[5..7])?;
    let day = digits(&raw[8..10])?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if year == 0 || day == 0 || day > days_in_month {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// ASCII digits only: no sign, no space.
fn digits(raw: &str) -> Option<i64> {
    raw.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| raw.parse().ok())
        .flatten()
}

/// Days since 1970-01-01 of a day of the proleptic Gregorian calendar
/// (Howard Hinnant's `days_from_civil`), for a year of 1 or more.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// How a value is compared: the suffix after `__` in the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lookup {
    /// `status=open`. Repeated (`status=open&status=closed`, a group of
    /// checkboxes), it is `IN`.
    Eq,
    /// `status__ne=open`. Null-safe: a row with no status is kept.
    Ne,
    /// `score__lt=5`.
    Lt,
    /// `score__le=5`.
    Le,
    /// `score__gt=5`.
    Gt,
    /// `score__ge=5`.
    Ge,
    /// `status__in=open,closed`.
    In,
    /// `closed_at__null=true`, or `false` for "has a value".
    Null,
}

impl Lookup {
    /// The suffix, without `__`. Empty for [`Lookup::Eq`].
    pub fn suffix(self) -> &'static str {
        match self {
            Lookup::Eq => "",
            Lookup::Ne => "ne",
            Lookup::Lt => "lt",
            Lookup::Le => "le",
            Lookup::Gt => "gt",
            Lookup::Ge => "ge",
            Lookup::In => "in",
            Lookup::Null => "null",
        }
    }

    fn from_suffix(suffix: &str) -> Option<Lookup> {
        Some(match suffix {
            "" | "eq" => Lookup::Eq,
            "ne" => Lookup::Ne,
            "lt" => Lookup::Lt,
            "le" => Lookup::Le,
            "gt" => Lookup::Gt,
            "ge" => Lookup::Ge,
            "in" => Lookup::In,
            "null" => Lookup::Null,
            _ => return None,
        })
    }

    fn key(self, name: &str) -> String {
        match self {
            Lookup::Eq => name.to_string(),
            other => format!("{name}__{}", other.suffix()),
        }
    }
}

#[derive(Clone, Debug)]
struct Field<C> {
    name: Name,
    column: C,
    kind: Kind,
    lookups: Vec<Lookup>,
}

/// A sort a request asked for: a declared column and a direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sort<C> {
    /// The query-string name: `created_at`.
    pub name: Name,
    /// The column.
    pub column: C,
    /// Which way.
    pub direction: Direction,
}

/// The filters and sorts one list accepts.
///
/// Built once, in code, from the entity's own column enum. Each name in the
/// query string is looked up here; a name that is not declared names no
/// column and is left alone, because `page`, `q` and the rest share the
/// query string.
#[derive(Clone, Debug)]
pub struct Filters<C: Column> {
    fields: Vec<Field<C>>,
    sorts: Vec<(Name, C)>,
    default_sort: Option<Sort<C>>,
}

impl<C: Column> Default for Filters<C> {
    fn default() -> Self {
        Filters {
            fields: Vec::new(),
            sorts: Vec::new(),
            default_sort: None,
        }
    }
}

impl<C: Column> Filters<C> {
    /// No filter, no sort.
    pub fn new() -> Self {
        Filters::default()
    }

    /// A filter of `kind` on `column`, read from `name`, with the lookups
    /// the kind allows.
    ///
    /// # Panics
    ///
    /// When `name` holds `__`, which separates the name from the lookup in
    /// the query string: `created__at` would be read as `created` with the
    /// lookup `at`, and the filter could never match.
    pub fn field(mut self, name: impl Into<Name>, column: C, kind: Kind) -> Self {
        let name = name.into();
        assert!(
            !name.contains("__"),
            "the filter name `{name}` holds `__`, which separates a name from its lookup\n\
             help: name the filter with one `_` at most between words, for example `{}`",
            name.replace("__", "_")
        );
        let lookups = kind.lookups().to_vec();
        self.fields.push(Field {
            name,
            column,
            kind,
            lookups,
        });
        self
    }

    /// A whole-number filter: `=`, `ne`, `lt`, `le`, `gt`, `ge`, `in`.
    pub fn int(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::Int)
    }

    /// A number filter, with the lookups of [`Filters::int`].
    pub fn float(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::Float)
    }

    /// A text filter: `=`, `ne`, `in`. Exact: a word inside the text is a
    /// search, and `brocanth-search` does it with an index.
    pub fn text(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::Text)
    }

    /// A filter whose value is one of `choices`: `=`, `ne`, `in`. Any other
    /// value is refused, so a select box cannot be edited into a query.
    pub fn choice(self, name: impl Into<Name>, column: C, choices: impl Into<Choices>) -> Self {
        self.field(name, column, Kind::Choice(choices.into()))
    }

    /// A yes-or-no filter: `=`.
    pub fn boolean(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::Bool)
    }

    /// A day filter on a `timestamptz` column, in UTC: `lt`, `le`, `gt`,
    /// `ge`. See [`Kind::Date`].
    pub fn date(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::Date)
    }

    /// A date-and-time filter on a `timestamptz` column, in UTC, with the
    /// lookups of [`Filters::date`]. See [`Kind::DateTime`].
    pub fn datetime(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::DateTime)
    }

    /// A day filter on a SQL `date` column, with the lookups and the input
    /// of [`Filters::date`]. The value binds as a `date`, so no time zone
    /// plays a part. See [`Kind::SqlDate`].
    pub fn sql_date(self, name: impl Into<Name>, column: C) -> Self {
        self.field(name, column, Kind::SqlDate)
    }

    /// Lets the last declared filter ask for absence: `name__null=true`.
    ///
    /// # Panics
    ///
    /// When the same column is also a sort: see [`Filters::sort`].
    pub fn nullable(mut self) -> Self {
        if let Some(field) = self.fields.last() {
            let column = field.column;
            let sorted = self
                .sorts
                .iter()
                .find(|(_, c)| *c == column)
                .map(|(n, _)| n);
            let sorted = sorted.or(self
                .default_sort
                .as_ref()
                .filter(|s| s.column == column)
                .map(|s| &s.name));
            if let Some(sort) = sorted {
                nullable_sort(sort, &field.name);
            }
        }
        if let Some(field) = self.fields.last_mut() {
            if !field.lookups.contains(&Lookup::Null) {
                field.lookups.push(Lookup::Null);
            }
        }
        self
    }

    /// Replaces the lookups of the last declared filter.
    pub fn only(mut self, lookups: &[Lookup]) -> Self {
        if let Some(field) = self.fields.last_mut() {
            field.lookups = lookups.to_vec();
        }
        self
    }

    /// A sort on `column`, asked for as `sort=name` or `sort=-name`.
    ///
    /// **The column must be `NOT NULL`.** The keyset cursor compares the sort
    /// key, and a row whose key is `NULL` matches no comparison: it shows on
    /// the first page and drops out of every later one.
    ///
    /// # Panics
    ///
    /// When a filter on the same column is declared [`Filters::nullable`]:
    /// that says the column holds `NULL`.
    pub fn sort(mut self, name: impl Into<Name>, column: C) -> Self {
        let name = name.into();
        self.refuse_nullable(&name, column);
        self.sorts.push((name, column));
        self
    }

    /// The sort when the request names none. It need not be declared with
    /// [`Filters::sort`]. The column must be `NOT NULL`, as for
    /// [`Filters::sort`].
    ///
    /// # Panics
    ///
    /// When a filter on the same column is declared [`Filters::nullable`].
    pub fn default_sort(mut self, name: impl Into<Name>, column: C, direction: Direction) -> Self {
        let name = name.into();
        self.refuse_nullable(&name, column);
        self.default_sort = Some(Sort {
            name,
            column,
            direction,
        });
        self
    }

    /// Reads the filters and the sort a query string asks for.
    ///
    /// An empty value is no filter: a GET form sends `status=` for a select
    /// left on "any".
    ///
    /// # Errors
    ///
    /// [`FilterError`] for a lookup the filter does not allow, a value that
    /// is not its kind, or a sort on a column that is not declared. Each one
    /// is a 400: ignoring it would answer a different question than the one
    /// that was asked.
    pub fn parse(&self, query_string: &str) -> Result<Applied<C>, FilterError> {
        let mut parts: Vec<Pred<C>> = Vec::new();
        let mut active: Vec<Active> = Vec::new();
        let mut equal: Vec<(usize, Vec<Value>)> = Vec::new();
        let mut sort = None;

        for (key, raw) in query::pairs(query_string) {
            if key == SORT {
                if !raw.is_empty() {
                    sort = Some(self.sort_from(&raw)?);
                }
                continue;
            }
            let (name, suffix) = key.split_once("__").unwrap_or((key.as_str(), ""));
            let Some((index, field)) = self.fields.iter().enumerate().find(|(_, f)| f.name == name)
            else {
                continue;
            };
            let Some(lookup) = Lookup::from_suffix(suffix).filter(|l| field.lookups.contains(l))
            else {
                return Err(FilterError::Lookup {
                    key: key.clone(),
                    allowed: field.lookups.iter().map(|l| l.key(&field.name)).collect(),
                });
            };
            if raw.is_empty() {
                continue;
            }
            let value = |raw: &str| {
                field.kind.parse(raw).ok_or_else(|| FilterError::Value {
                    key: key.clone(),
                    value: raw.to_string(),
                    expected: field.kind.describe(),
                })
            };
            let pred = match lookup {
                // A time value over a `timestamptz` names a span: `ge` and
                // `le` keep it, `gt` and `lt` leave it out (Kind::Date). A
                // `Kind::SqlDate` is the day itself, compared as it is below.
                Lookup::Lt | Lookup::Le | Lookup::Gt | Lookup::Ge
                    if matches!(field.kind, Kind::Date | Kind::DateTime) =>
                {
                    let (start, end) = field.kind.span(&raw).ok_or_else(|| FilterError::Value {
                        key: key.clone(),
                        value: raw.clone(),
                        expected: field.kind.describe(),
                    })?;
                    Some(match lookup {
                        Lookup::Lt => Pred::lt(field.column, Value::Timestamptz(start)),
                        Lookup::Le => Pred::lt(field.column, Value::Timestamptz(end)),
                        Lookup::Gt => Pred::ge(field.column, Value::Timestamptz(end)),
                        _ => Pred::ge(field.column, Value::Timestamptz(start)),
                    })
                }
                Lookup::Eq => {
                    let v = value(&raw)?;
                    match equal.iter_mut().find(|(i, _)| *i == index) {
                        Some((_, values)) if values.len() >= MAX_VALUES => {
                            return Err(FilterError::TooMany {
                                key: key.clone(),
                                max: MAX_VALUES,
                            })
                        }
                        Some((_, values)) => values.push(v),
                        None => equal.push((index, vec![v])),
                    }
                    None
                }
                Lookup::Ne => Some(Pred::is_not(field.column, value(&raw)?)),
                Lookup::Lt => Some(Pred::lt(field.column, value(&raw)?)),
                Lookup::Le => Some(Pred::le(field.column, value(&raw)?)),
                Lookup::Gt => Some(Pred::gt(field.column, value(&raw)?)),
                Lookup::Ge => Some(Pred::ge(field.column, value(&raw)?)),
                Lookup::In => {
                    let parts: Vec<&str> = raw.split(',').filter(|part| !part.is_empty()).collect();
                    if parts.is_empty() {
                        // `id__in=,` names no value: no filter, as for an
                        // empty value. `IN ()` would hide every row.
                        continue;
                    }
                    if parts.len() > MAX_VALUES {
                        return Err(FilterError::TooMany {
                            key: key.clone(),
                            max: MAX_VALUES,
                        });
                    }
                    let values = parts
                        .into_iter()
                        .map(value)
                        .collect::<Result<Vec<_>, _>>()?;
                    Some(Pred::one_of(field.column, values))
                }
                Lookup::Null => match Kind::Bool.parse(&raw) {
                    Some(Value::Bool(true)) => Some(Pred::is_null(field.column)),
                    Some(_) => Some(Pred::is_not_null(field.column)),
                    None => {
                        return Err(FilterError::Value {
                            key: key.clone(),
                            value: raw.clone(),
                            expected: Kind::Bool.describe(),
                        })
                    }
                },
            };
            parts.extend(pred);
            active.push(Active {
                name: field.name.clone(),
                lookup,
                value: raw,
            });
        }

        for (index, mut values) in equal {
            let column = self.fields[index].column;
            parts.push(if values.len() == 1 {
                Pred::eq(column, values.remove(0))
            } else {
                Pred::one_of(column, values)
            });
        }

        Ok(Applied {
            pred: Pred::all(parts),
            active,
            asked_sort: sort.is_some(),
            sort: sort.or_else(|| self.default_sort.clone()),
        })
    }

    fn refuse_nullable(&self, sort: &str, column: C) {
        let nullable = self
            .fields
            .iter()
            .find(|f| f.column == column && f.lookups.contains(&Lookup::Null));
        if let Some(field) = nullable {
            nullable_sort(sort, &field.name);
        }
    }

    fn sort_from(&self, raw: &str) -> Result<Sort<C>, FilterError> {
        let (direction, name) = query::sort(raw);
        self.sorts
            .iter()
            .find(|(declared, _)| *declared == name)
            .map(|(declared, column)| Sort {
                name: declared.clone(),
                column: *column,
                direction,
            })
            .ok_or_else(|| FilterError::Sort {
                name: name.to_string(),
                allowed: self.sorts.iter().map(|(n, _)| (*n).to_string()).collect(),
            })
    }
}

/// A sort on a column that a filter says can be `NULL`.
fn nullable_sort(sort: &str, filter: &str) -> ! {
    panic!(
        "the sort `{sort}` is on the column of the nullable filter `{filter}`: a row with \
         a NULL sort key drops out of every page after the first\n\
         help: sort on a NOT NULL column, or make the column NOT NULL and drop `.nullable()`"
    )
}

/// One filter a request set, as it was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Active {
    /// The declared name.
    pub name: Name,
    /// How it compares.
    pub lookup: Lookup,
    /// The raw value, decoded.
    pub value: String,
}

/// What one request asked for: a predicate and a sort.
#[derive(Clone, Debug)]
pub struct Applied<C: Column> {
    pred: Pred<C>,
    active: Vec<Active>,
    sort: Option<Sort<C>>,
    asked_sort: bool,
}

impl<C: Column> Applied<C> {
    /// The filters, as one predicate. [`Pred::Always`] when none is set.
    ///
    /// Do not compile it alone: [`Applied::within`] ANDs it with the rule.
    pub fn pred(&self) -> &Pred<C> {
        &self.pred
    }

    /// The filters, owned, for a caller that ANDs them itself, such as
    /// `brocanth_resource::Resource::filter`.
    pub fn into_pred(self) -> Pred<C> {
        self.pred
    }

    /// The policy's rule AND the filters.
    ///
    /// A filter narrows what the rule admits and never widens it. A rule of
    /// [`Pred::Never`] stays `Never`.
    pub fn within(&self, rule: Pred<C>) -> Pred<C> {
        rule.and(self.pred.clone())
    }

    /// The rule AND the filters, compiled: the `WHERE` of the count and of
    /// the page. Give both the same condition, so the total counts the rows
    /// the pages show.
    ///
    /// # Errors
    ///
    /// What [`Pred::condition`] returns.
    pub fn condition<E: Entity<Column = C>>(
        &self,
        rule: Pred<C>,
        dialect: Dialect,
    ) -> Result<Condition, CompileError> {
        self.within(rule).condition::<E>(dialect)
    }

    /// The sort the request asked for, or the declared default.
    pub fn sort(&self) -> Option<Sort<C>> {
        self.sort.clone()
    }

    /// The keyset order for this sort, with `key` (the primary key) as the
    /// tie-breaker. The key alone, ascending, when there is no sort.
    pub fn keyset(&self, key: C) -> Keyset<C> {
        match &self.sort {
            Some(sort) => Keyset::new(sort.column, key, sort.direction),
            None => Keyset::by_key(key, Direction::Ascending),
        }
    }

    /// The `ORDER BY` list for this sort, with `key` last so two pages never
    /// share a row: `"posts"."created_at" DESC, "posts"."id" DESC`.
    ///
    /// # Errors
    ///
    /// What [`Keyset::order_by`] returns.
    pub fn order_by<E: Entity<Column = C>>(&self, key: C) -> Result<String, CompileError> {
        self.keyset(key).order_by::<E>()
    }

    /// Each filter the request set, in the order it set them.
    pub fn active(&self) -> &[Active] {
        &self.active
    }

    /// The raw value of `name` with `lookup`, to fill a form field back in.
    pub fn value(&self, name: &str, lookup: Lookup) -> Option<&str> {
        self.active
            .iter()
            .find(|a| a.name == name && a.lookup == lookup)
            .map(|a| a.value.as_str())
    }

    /// Whether `name` is set to `value` with `=`: a checkbox to tick, an
    /// option to select.
    pub fn is(&self, name: &str, value: &str) -> bool {
        self.active
            .iter()
            .any(|a| a.name == name && a.lookup == Lookup::Eq && a.value == value)
    }

    /// Whether the request set no filter.
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// The `sort` value to write back into a link: `-created_at`. `None`
    /// when the request named none, so a link keeps the default implicit.
    pub fn sort_param(&self) -> Option<String> {
        let sort = self.sort.as_ref().filter(|_| self.asked_sort)?;
        Some(match sort.direction {
            Direction::Ascending => sort.name.to_string(),
            Direction::Descending => format!("-{}", sort.name),
        })
    }
}

/// A query string the declaration refuses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterError {
    /// A lookup the filter does not allow: `status__gt`.
    Lookup {
        /// The key as written.
        key: String,
        /// The keys the filter accepts.
        allowed: Vec<String>,
    },
    /// A value that is not the filter's kind.
    Value {
        /// The key as written.
        key: String,
        /// The value as written.
        value: String,
        /// What the filter takes.
        expected: String,
    },
    /// More values for one filter than [`MAX_VALUES`].
    TooMany {
        /// The key as written.
        key: String,
        /// The cap.
        max: usize,
    },
    /// A sort on a name that is not declared.
    Sort {
        /// The name as written, without `-`.
        name: String,
        /// The names that may be sorted on.
        allowed: Vec<String>,
    },
}

impl fmt::Display for FilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FilterError::Lookup { key, allowed } => write!(
                f,
                "`{key}` is not a filter this list accepts\n\
                 help: use one of {}",
                allowed.join(", ")
            ),
            FilterError::Value {
                key,
                value,
                expected,
            } => write!(
                f,
                "`{key}={value}`: the value is not {expected}\n\
                 help: give `{key}` {expected}, or leave it empty to drop the filter"
            ),
            FilterError::TooMany { key, max } => write!(
                f,
                "`{key}` has more than {max} values\n\
                 help: ask for {max} values or fewer, and narrow the list with another filter"
            ),
            FilterError::Sort { name, allowed } if allowed.is_empty() => write!(
                f,
                "`sort={name}`: this list has no sort\n\
                 help: drop `sort`"
            ),
            FilterError::Sort { name, allowed } => write!(
                f,
                "`sort={name}`: `{name}` is not a column this list sorts on\n\
                 help: use one of {}, with `-` in front for largest first",
                allowed.join(", ")
            ),
        }
    }
}

impl std::error::Error for FilterError {}

#[cfg(test)]
mod tests {
    use super::{day, FilterError, Filters, Kind};
    use brocanth_policy::{Column, Dialect, Entity, Ident, Value};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum EventColumn {
        Id,
        At,
    }

    impl Column for EventColumn {
        const ALL: &'static [Self] = &[Self::Id, Self::At];
        fn name(&self) -> &'static str {
            match self {
                Self::Id => "id",
                Self::At => "at",
            }
        }
    }

    struct Event;

    impl Entity for Event {
        type Column = EventColumn;
        const TABLE: Ident = Ident::must("events");
        const PRIMARY_KEY: EventColumn = EventColumn::Id;
    }

    const DAY: i64 = 86_400_000_000;

    #[test]
    fn a_date_range_keeps_both_days_and_compares_instants() {
        let filters = Filters::new().date("at", EventColumn::At);
        let applied = filters
            .parse("at__ge=1970-01-02&at__le=1970-01-03")
            .unwrap();
        let (sql, binds) = applied
            .condition::<Event>(brocanth_policy::Pred::Always, Dialect::Postgres)
            .unwrap()
            .into_parts();
        assert_eq!(sql, r#"("events"."at" >= $1) AND ("events"."at" < $2)"#);
        assert_eq!(
            binds,
            [Value::Timestamptz(DAY), Value::Timestamptz(3 * DAY)],
            "from the 2nd's first instant to before the 4th's"
        );
        let applied = filters
            .parse("at__gt=1970-01-02&at__lt=1970-01-05")
            .unwrap();
        let (sql, binds) = applied
            .condition::<Event>(brocanth_policy::Pred::Always, Dialect::Postgres)
            .unwrap()
            .into_parts();
        assert_eq!(sql, r#"("events"."at" >= $1) AND ("events"."at" < $2)"#);
        assert_eq!(
            binds,
            [Value::Timestamptz(2 * DAY), Value::Timestamptz(4 * DAY)]
        );
        assert_eq!(applied.value("at", super::Lookup::Gt), Some("1970-01-02"));
    }

    #[test]
    fn a_bad_date_or_an_equal_date_is_refused_with_help() {
        let filters = Filters::new()
            .date("at", EventColumn::At)
            .datetime("seen", EventColumn::At);
        let error = filters.parse("at__ge=2026-02-30").unwrap_err();
        assert!(matches!(error, FilterError::Value { .. }), "{error:?}");
        let text = error.to_string();
        assert!(
            text.contains("`at__ge=2026-02-30`: the value is not a date, `YYYY-MM-DD`"),
            "{text}"
        );
        assert!(text.contains("help:"), "{text}");
        let text = filters
            .parse("seen__le=2026-01-05T10:00Z")
            .unwrap_err()
            .to_string();
        assert!(text.contains("in UTC"), "{text}");
        let error = filters.parse("at=2026-01-05").unwrap_err();
        assert!(matches!(error, FilterError::Lookup { .. }), "{error:?}");
        assert!(error.to_string().contains("at__ge"), "{error}");
        assert!(
            filters.parse("at__ge=&seen__le=").unwrap().is_empty(),
            "empty is no filter"
        );
    }

    #[test]
    fn a_sql_date_range_compares_days_with_days() {
        let filters = Filters::new().sql_date("due", EventColumn::At);
        let applied = filters
            .parse("due__ge=1970-01-02&due__le=1970-01-03")
            .unwrap();
        let (sql, binds) = applied
            .condition::<Event>(brocanth_policy::Pred::Always, Dialect::Postgres)
            .unwrap()
            .into_parts();
        assert_eq!(sql, r#"("events"."at" >= $1) AND ("events"."at" <= $2)"#);
        assert_eq!(
            binds,
            [Value::Date(1), Value::Date(2)],
            "days, not instants"
        );
        let applied = filters
            .parse("due__gt=1970-01-02&due__lt=1970-01-05")
            .unwrap();
        let (sql, binds) = applied
            .condition::<Event>(brocanth_policy::Pred::Always, Dialect::Postgres)
            .unwrap()
            .into_parts();
        assert_eq!(sql, r#"("events"."at" > $1) AND ("events"."at" < $2)"#);
        assert_eq!(binds, [Value::Date(1), Value::Date(4)]);
        assert_eq!(applied.value("due", super::Lookup::Lt), Some("1970-01-05"));
        assert!(Kind::SqlDate.is_time(), "the form draws it as a range");
        assert_eq!(Kind::SqlDate.span("1970-01-02"), Some((DAY, 2 * DAY)));
    }

    #[test]
    fn a_bad_sql_date_or_an_equal_one_is_refused_as_a_date_is() {
        let filters = Filters::new().sql_date("due", EventColumn::At);
        for raw in ["2026-02-30", "12/31/2026", "2026-12-01T10:00", "0000-01-01"] {
            let error = filters.parse(&format!("due__ge={raw}")).unwrap_err();
            assert!(matches!(error, FilterError::Value { .. }), "{error:?}");
            let text = error.to_string();
            assert!(
                text.contains(&format!(
                    "`due__ge={raw}`: the value is not a date, `YYYY-MM-DD`"
                )),
                "{text}"
            );
            assert!(text.contains("help:"), "{text}");
        }
        let error = filters.parse("due=2026-01-05").unwrap_err();
        assert!(matches!(error, FilterError::Lookup { .. }), "{error:?}");
        assert!(error.to_string().contains("due__ge"), "{error}");
        assert!(filters.parse("due__ge=&due__le=").unwrap().is_empty());
        // A value with spaces around it is read as a date is.
        let applied = filters.parse("due__ge=%201970-01-01").unwrap();
        let (_, binds) = applied
            .condition::<Event>(brocanth_policy::Pred::Always, Dialect::Postgres)
            .unwrap()
            .into_parts();
        assert_eq!(binds, [Value::Date(0)]);
    }

    #[test]
    fn a_day_counts_from_1970() {
        assert_eq!(day("1970-01-01"), Some(0));
        assert_eq!(day("1969-12-31"), Some(-1));
        assert_eq!(day("2000-03-01"), Some(11_017));
        assert_eq!(day("2024-02-29"), Some(19_782));
        assert_eq!(day("0001-01-01"), Some(-719_162));
        assert_eq!(day("9999-12-31"), Some(2_932_896));
    }

    #[test]
    fn a_day_that_is_not_in_the_calendar_is_refused() {
        for raw in [
            "2023-02-29",
            "1900-02-29",
            "2026-04-31",
            "2026-13-01",
            "2026-00-10",
            "2026-01-00",
            "0000-01-01",
            "2026-1-01",
            "26-01-01",
            "2026/01/01",
            "+026-01-01",
            "2026-01-01T",
        ] {
            assert_eq!(day(raw), None, "{raw}");
        }
        assert_eq!(day("2000-02-29"), Some(11_016));
    }

    #[test]
    fn a_moment_names_its_minute_or_its_second() {
        let minute = Kind::DateTime.span("1970-01-02T00:01").unwrap();
        assert_eq!(minute, (86_460_000_000, 86_520_000_000));
        let second = Kind::DateTime.span("1970-01-01T00:00:59").unwrap();
        assert_eq!(second, (59_000_000, 60_000_000));
        for raw in [
            "1970-01-01",
            "1970-01-01T24:00",
            "1970-01-01T10:60",
            "1970-01-01T10:00:60",
            "1970-01-01T10:00Z",
            "1970-01-01 10:00",
            "1970-01-01T10:00:00.5",
            "1970-01-01T1:00",
        ] {
            assert_eq!(Kind::DateTime.span(raw), None, "{raw}");
        }
    }
}
