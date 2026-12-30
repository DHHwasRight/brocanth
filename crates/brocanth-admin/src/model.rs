//! What the admin knows about a model, a column, a value and a row.
//!
//! None of it comes from SeaORM directly. [`crate::data::AdminData`] hands
//! these over, and [`crate::discovery`] builds them from whatever the
//! application's registry reports — so this crate compiles, renders and is
//! tested with no SQL driver in its tree at all.

use std::fmt;

/// The coarse shape of a column, which is what decides a form widget.
///
/// SeaORM's `Schema::json_schema_from_entity` emits a type *name* per column.
/// [`ColumnKind::from_type_name`] folds that spelling into this set; anything
/// unrecognised lands on [`ColumnKind::Unknown`] and gets a text input, which
/// is the safe answer rather than a wrong one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ColumnKind {
    /// A short string: `char`, `string`, `var_char`.
    Text,
    /// A long string: `text`. Gets a textarea.
    LongText,
    /// Any width of integer.
    Integer,
    /// `float`, `double`.
    Float,
    /// `decimal`, `money`.
    Decimal,
    /// `boolean`.
    Boolean,
    /// `date`.
    Date,
    /// `time`.
    Time,
    /// `date_time`, `timestamp`, `timestamp_with_time_zone`.
    DateTime,
    /// `uuid`.
    Uuid,
    /// `json`, `json_binary`.
    Json,
    /// `binary`, `var_binary`, `blob`. Never editable in a form.
    Binary,
    /// A database enum. The variants live on [`ColumnDescriptor::variants`].
    Enumeration,
    /// A spelling this crate does not know.
    Unknown,
}

impl ColumnKind {
    /// Every variant, so a test can assert a widget exists for each one.
    pub const ALL: &'static [ColumnKind] = &[
        ColumnKind::Text,
        ColumnKind::LongText,
        ColumnKind::Integer,
        ColumnKind::Float,
        ColumnKind::Decimal,
        ColumnKind::Boolean,
        ColumnKind::Date,
        ColumnKind::Time,
        ColumnKind::DateTime,
        ColumnKind::Uuid,
        ColumnKind::Json,
        ColumnKind::Binary,
        ColumnKind::Enumeration,
        ColumnKind::Unknown,
    ];

    /// Folds a SeaORM column-type spelling into a kind.
    ///
    /// Case and separators are ignored, so `DateTime`, `date_time` and
    /// `datetime` all arrive at [`ColumnKind::DateTime`]. An unknown spelling
    /// is [`ColumnKind::Unknown`] rather than a panic: a new SeaORM column
    /// type must not take the admin down.
    pub fn from_type_name(name: &str) -> ColumnKind {
        let flat: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match flat.as_str() {
            "char" | "string" | "varchar" => ColumnKind::Text,
            "text" => ColumnKind::LongText,
            "tinyinteger" | "smallinteger" | "integer" | "biginteger" | "tinyunsigned"
            | "smallunsigned" | "unsigned" | "bigunsigned" | "int" | "bigint" | "smallint"
            | "year" => ColumnKind::Integer,
            "float" | "double" | "real" => ColumnKind::Float,
            "decimal" | "money" | "numeric" => ColumnKind::Decimal,
            "boolean" | "bool" => ColumnKind::Boolean,
            "date" => ColumnKind::Date,
            "time" => ColumnKind::Time,
            "datetime" | "timestamp" | "timestampwithtimezone" | "timestamptz" => {
                ColumnKind::DateTime
            }
            "uuid" => ColumnKind::Uuid,
            "json" | "jsonbinary" | "jsonb" => ColumnKind::Json,
            "binary" | "varbinary" | "blob" | "bit" | "varbit" => ColumnKind::Binary,
            "enum" | "enumeration" => ColumnKind::Enumeration,
            _ => ColumnKind::Unknown,
        }
    }

    /// Whether a value of this kind is a number, which decides both the input
    /// type and the coercion applied to what was typed.
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            ColumnKind::Integer | ColumnKind::Float | ColumnKind::Decimal
        )
    }
}

/// Where a foreign key points, and how to label what it points at.
///
/// SeaORM reports columns and relations through two different APIs, so this
/// does not fall out of `json_schema_from_entity`. It is supplied by the data
/// source, or declared on the model's configuration with
/// [`crate::config::ModelAdmin::foreign_key`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Relation {
    /// The key of the model this column points at.
    pub target: String,
    /// The column on the target that this one matches, usually its primary key.
    pub target_column: String,
}

impl Relation {
    /// A relation to `target`'s column `target_column`.
    pub fn new(target: impl Into<String>, target_column: impl Into<String>) -> Self {
        Relation {
            target: target.into(),
            target_column: target_column.into(),
        }
    }
}

/// One column, as the admin needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ColumnDescriptor {
    /// Column name as the database spells it.
    pub name: String,
    /// The coarse type.
    pub kind: ColumnKind,
    /// Whether the column accepts `NULL`.
    pub nullable: bool,
    /// Whether the column carries a unique constraint.
    pub unique: bool,
    /// Whether the column is part of the primary key.
    pub primary_key: bool,
    /// Whether the database fills the column in, so a create form must not.
    pub auto_generated: bool,
    /// Character limit, when the schema states one.
    pub max_length: Option<u32>,
    /// Enum variants, when [`ColumnKind::Enumeration`].
    pub variants: Vec<String>,
    /// Where this column points, when it is a foreign key.
    pub relation: Option<Relation>,
}

impl ColumnDescriptor {
    /// A column of `kind`, not null, not unique, not a key.
    pub fn new(name: impl Into<String>, kind: ColumnKind) -> Self {
        ColumnDescriptor {
            name: name.into(),
            kind,
            nullable: false,
            unique: false,
            primary_key: false,
            auto_generated: false,
            max_length: None,
            variants: Vec::new(),
            relation: None,
        }
    }

    /// Marks the column nullable.
    pub fn nullable(mut self) -> Self {
        self.nullable = true;
        self
    }

    /// Marks the column unique.
    pub fn unique(mut self) -> Self {
        self.unique = true;
        self
    }

    /// Marks the column a database-generated primary key.
    pub fn primary_key(mut self) -> Self {
        self.primary_key = true;
        self.auto_generated = true;
        self
    }

    /// Sets a character limit.
    pub fn max_length(mut self, max: u32) -> Self {
        self.max_length = Some(max);
        self
    }

    /// Declares the enum variants, and sets the kind to match.
    pub fn variants<I, S>(mut self, variants: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.variants = variants.into_iter().map(Into::into).collect();
        self.kind = ColumnKind::Enumeration;
        self
    }

    /// Declares the column a foreign key.
    pub fn references(mut self, target: impl Into<String>, column: impl Into<String>) -> Self {
        self.relation = Some(Relation::new(target, column));
        self
    }

    /// A human label for the column: `author_id` becomes `Author`.
    ///
    /// The `_id` suffix is dropped for a foreign key because the field shows a
    /// record, not a number, and labelling it "Author id" beside a name is the
    /// small lie that makes an admin feel generated.
    pub fn label(&self) -> String {
        let base = if self.relation.is_some() {
            self.name.strip_suffix("_id").unwrap_or(&self.name)
        } else {
            &self.name
        };
        humanise(base)
    }
}

/// One model, as the admin needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModelDescriptor {
    /// The slug this model is addressed by in a URL, and the key every other
    /// part of the admin refers to it with.
    pub key: String,
    /// Rust module path, as the entity registry reports it. Used to filter
    /// discovery and shown in the index.
    pub module_path: String,
    /// Table name.
    pub table: String,
    /// Columns, in declaration order.
    pub columns: Vec<ColumnDescriptor>,
}

impl ModelDescriptor {
    /// A model with no columns.
    pub fn new(key: impl Into<String>, table: impl Into<String>) -> Self {
        let key = key.into();
        ModelDescriptor {
            module_path: String::new(),
            table: table.into(),
            key,
            columns: Vec::new(),
        }
    }

    /// Adds a column.
    pub fn with(mut self, column: ColumnDescriptor) -> Self {
        self.columns.push(column);
        self
    }

    /// Sets the module path.
    pub fn in_module(mut self, module_path: impl Into<String>) -> Self {
        self.module_path = module_path.into();
        self
    }

    /// A column by name.
    pub fn column(&self, name: &str) -> Option<&ColumnDescriptor> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// The primary-key columns, in declaration order.
    pub fn key_columns(&self) -> Vec<&ColumnDescriptor> {
        self.columns.iter().filter(|c| c.primary_key).collect()
    }

    /// A human name for the model: `blog_post` becomes `Blog post`.
    pub fn label(&self) -> String {
        humanise(&self.key)
    }
}

/// One stored value.
///
/// Deliberately small. An admin renders HTML and reads form posts, so a date
/// is text that the data source formatted and will parse back; adding a date
/// type here would mean choosing a date library, and §8 says the core of a
/// thing ships nothing it was not asked for.
///
/// [`Value::Instant`] and [`Value::Date`] are the two exceptions, and they
/// choose no library: an instant is a count of microseconds, a date a count
/// of days. Only a filter of the list carries one (docs/tanstack.md T120,
/// T139); a row's date is still text.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Value {
    /// `NULL`.
    Null,
    /// Text, and anything the data source chose to spell as text.
    Text(String),
    /// A whole number.
    Int(i64),
    /// A fractional number.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// An instant, as microseconds since 1970-01-01 UTC: the bound of a
    /// date filter. A SQL source binds it as a `timestamptz`; a source that
    /// holds its rows in memory compares it with
    /// [`Value::as_instant`] of the cell.
    Instant(i64),
    /// A day, as days since 1970-01-01: the bound of a filter on a SQL
    /// `date` column, which compares day with day (docs/tanstack.md T139).
    /// A SQL source binds it as a `date`, so no time zone takes part; a
    /// source that holds its rows in memory compares it with
    /// [`Value::as_date`] of the cell.
    Date(i32),
}

impl Value {
    /// Whether this is `NULL`.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// The value as a form field would carry it. `NULL` is the empty string;
    /// an instant is RFC 3339 in UTC, `2026-12-29T14:30:00Z`; a date is
    /// `2026-12-29`.
    pub fn as_input(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Text(s) => s.clone(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => f.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Instant(at) => rfc3339(*at),
            Value::Date(days) => day_text(*days),
        }
    }

    /// The day this value names, as days since 1970-01-01, or `None`.
    ///
    /// Text is read as a data source spells a SQL `date`: `2026-12-29`,
    /// nothing before or after it.
    pub fn as_date(&self) -> Option<i32> {
        match self {
            Value::Date(days) => Some(*days),
            Value::Text(text) => brocanth_table::filters::Kind::SqlDate
                .span(text)
                .and_then(|(start, _)| i32::try_from(start.div_euclid(DAY)).ok()),
            _ => None,
        }
    }

    /// The instant this value names, as microseconds since 1970-01-01 UTC,
    /// or `None`.
    ///
    /// Text is read as a data source spells a date or a moment:
    /// `2026-12-29` (its first instant), `2026-12-29T14:30`,
    /// `2026-12-29 14:30:15.25`, each with an optional `Z` or offset
    /// (`+02:00`, `-0530`, `+02`). With no offset the text is UTC.
    pub fn as_instant(&self) -> Option<i64> {
        match self {
            Value::Instant(at) => Some(*at),
            Value::Text(text) => instant_of(text),
            _ => None,
        }
    }

    /// Whether the value is truthy, for a checkbox.
    pub fn as_bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Text(s) => matches!(s.as_str(), "true" | "1" | "t" | "yes" | "on"),
            _ => false,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // A cell is read by a person, so `NULL` is spelled, not blank:
            // an empty string and a null look identical in a table otherwise.
            Value::Null => f.write_str("—"),
            Value::Text(s) => f.write_str(s),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(v) => write!(f, "{v}"),
            Value::Bool(true) => f.write_str("yes"),
            Value::Bool(false) => f.write_str("no"),
            Value::Instant(at) => f.write_str(&rfc3339(*at)),
            Value::Date(days) => f.write_str(&day_text(*days)),
        }
    }
}

const MICROS: i64 = 1_000_000;
/// A day, in microseconds.
const DAY: i64 = 86_400 * MICROS;

/// A day as `2026-12-29`.
fn day_text(days: i32) -> String {
    let (year, month, day) = civil(i64::from(days));
    format!("{year:04}-{month:02}-{day:02}")
}

/// `text` as an instant: a date, or a date and a clock with an optional
/// fraction and offset. See [`Value::as_instant`].
fn instant_of(text: &str) -> Option<i64> {
    use brocanth_table::filters::Kind;
    let text = text.trim();
    let date = text.get(..10)?;
    let rest = text.get(10..)?;
    if rest.is_empty() {
        return Kind::Date.span(date).map(|(start, _)| start);
    }
    let rest = rest.strip_prefix('T').or_else(|| rest.strip_prefix(' '))?;
    let with_seconds = rest.as_bytes().get(5) == Some(&b':');
    let clock = rest.get(..if with_seconds { 8 } else { 5 })?;
    let mut rest = &rest[clock.len()..];
    let mut fraction = 0;
    if let Some(after) = rest.strip_prefix('.') {
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let six: String = after[..digits]
            .chars()
            .chain(std::iter::repeat('0'))
            .take(6)
            .collect();
        fraction = six.parse::<i64>().ok()?;
        rest = &after[digits..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let zone = rest[1..].replace(':', "");
            if !(zone.len() == 2 || zone.len() == 4) || !zone.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let hours: i64 = zone[..2].parse().ok()?;
            let minutes: i64 = zone
                .get(2..)
                .filter(|m| !m.is_empty())
                .map_or(Some(0), |m| m.parse().ok())?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            sign * (hours * 3_600 + minutes * 60)
        }
    };
    let (start, _) = Kind::DateTime.span(&format!("{date}T{clock}"))?;
    Some(start + fraction - offset * MICROS)
}

/// An instant as RFC 3339 in UTC: `2026-12-29T14:30:00Z`, with the
/// microseconds when there are any.
fn rfc3339(at: i64) -> String {
    let seconds = at.div_euclid(MICROS);
    let fraction = at.rem_euclid(MICROS);
    let (year, month, day) = civil(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    let clock = format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        of_day / 3_600,
        of_day / 60 % 60,
        of_day % 60
    );
    match fraction {
        0 => format!("{clock}Z"),
        _ => format!("{clock}.{fraction:06}Z"),
    }
}

/// The day of the proleptic Gregorian calendar `days` after 1970-01-01
/// (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Text(s.to_string())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Text(s)
    }
}

impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Value::Int(i)
    }
}

impl From<i32> for Value {
    fn from(i: i32) -> Self {
        Value::Int(i64::from(i))
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Float(v)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}

/// One record: column names to values, in column order.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Row {
    values: Vec<(String, Value)>,
}

impl Row {
    /// An empty row.
    pub fn new() -> Self {
        Row::default()
    }

    /// Adds a value, replacing one already under that name.
    pub fn with(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.set(name, value);
        self
    }

    /// Sets a value, replacing one already under that name.
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<Value>) {
        let name = name.into();
        let value = value.into();
        match self.values.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = value,
            None => self.values.push((name, value)),
        }
    }

    /// A value by column name.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Every value, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.values.iter().map(|(n, v)| (n.as_str(), v))
    }

    /// Keeps only the values whose column name passes `keep`.
    ///
    /// The admin takes a column the read mask refuses out of each row this
    /// way, before anything draws it (docs/tanstack.md T128).
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.values.retain(|(name, _)| keep(name));
    }

    /// Whether the row holds nothing.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// How many values the row holds.
    pub fn len(&self) -> usize {
        self.values.len()
    }
}

/// One record's primary key, as text, because that is what a URL carries.
///
/// Composite keys are supported: the parts keep their column names, and the
/// URL form joins the values with a comma.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PrimaryKey {
    parts: Vec<(String, String)>,
}

impl PrimaryKey {
    /// A single-column key.
    pub fn single(column: impl Into<String>, value: impl fmt::Display) -> Self {
        PrimaryKey {
            parts: vec![(column.into(), value.to_string())],
        }
    }

    /// A key from named parts.
    pub fn from_parts<I, S, T>(parts: I) -> Self
    where
        I: IntoIterator<Item = (S, T)>,
        S: Into<String>,
        T: Into<String>,
    {
        PrimaryKey {
            parts: parts
                .into_iter()
                .map(|(a, b)| (a.into(), b.into()))
                .collect(),
        }
    }

    /// Reads the key out of a row, or `None` when a key column is missing.
    pub fn from_row(model: &ModelDescriptor, row: &Row) -> Option<Self> {
        let columns = model.key_columns();
        if columns.is_empty() {
            return None;
        }
        let mut parts = Vec::with_capacity(columns.len());
        for column in columns {
            let value = row.get(&column.name)?;
            parts.push((column.name.clone(), value.as_input()));
        }
        Some(PrimaryKey { parts })
    }

    /// Parses the URL form back into a key, given the model it belongs to.
    pub fn parse(model: &ModelDescriptor, segment: &str) -> Option<Self> {
        let columns = model.key_columns();
        if columns.is_empty() {
            return None;
        }
        let values: Vec<String> = segment
            .split(',')
            .map(crate::query::decode_segment)
            .collect();
        if values.len() != columns.len() || values.iter().any(String::is_empty) {
            return None;
        }
        Some(PrimaryKey {
            parts: columns
                .iter()
                .zip(values)
                .map(|(c, v)| (c.name.clone(), v))
                .collect(),
        })
    }

    /// The URL form: each part percent-encoded, joined by `,`.
    ///
    /// Encoded, so a text key that holds `,`, `/`, `?` or a space is one
    /// path segment and [`PrimaryKey::parse`] reads back the same parts.
    pub fn to_segment(&self) -> String {
        self.parts
            .iter()
            .map(|(_, v)| crate::query::percent_encode(v))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The stored values, not encoded, joined by `,`: `7`, `a/b`, or `1,2`
    /// for a composite key. What a journal and a history record, the way
    /// the model layer names a row. Not for a URL: see
    /// [`PrimaryKey::to_segment`].
    pub fn to_text(&self) -> String {
        self.parts
            .iter()
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The named parts.
    pub fn parts(&self) -> &[(String, String)] {
        &self.parts
    }

    /// One part by column name.
    pub fn get(&self, column: &str) -> Option<&str> {
        self.parts
            .iter()
            .find(|(n, _)| n == column)
            .map(|(_, v)| v.as_str())
    }
}

impl fmt::Display for PrimaryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_segment())
    }
}

/// `author_id` becomes `Author id`; `blog_post` becomes `Blog post`.
pub(crate) fn humanise(name: &str) -> String {
    let words = name.replace(['_', '-'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_reads_as_the_instant_a_source_spells() {
        let at = |text: &str| Value::Text(text.into()).as_instant();
        assert_eq!(at("1970-01-02"), Some(DAY));
        assert_eq!(at("1970-01-02T00:01"), Some(DAY + 60 * MICROS));
        assert_eq!(at("1970-01-02 00:00:01"), Some(DAY + MICROS));
        assert_eq!(at("1970-01-02T00:00:00.25Z"), Some(DAY + MICROS / 4));
        assert_eq!(at("1970-01-02T00:00:00.000001"), Some(DAY + 1));
        // An offset: 02:00 at +02:00 is midnight UTC.
        assert_eq!(at("1970-01-02T02:00:00+02:00"), Some(DAY));
        assert_eq!(at("1970-01-01T19:00:00-0500"), Some(DAY));
        assert_eq!(at("1970-01-02T02:00+02"), Some(DAY));
        for bad in [
            "",
            "1970-02-30",
            "1970-01-02T",
            "1970-01-02T24:00",
            "1970-01-02T00:00:00.",
            "1970-01-02T00:00:00+2",
            "1970-01-02T00:00:00 UTC",
            "yesterday",
            "1970-01-02Té",
        ] {
            assert_eq!(at(bad), None, "{bad}");
        }
        assert_eq!(Value::Int(3).as_instant(), None);
        assert_eq!(Value::Instant(7).as_instant(), Some(7));
    }

    #[test]
    fn a_date_reads_and_writes_as_its_day() {
        assert_eq!(Value::Date(0).as_input(), "1970-01-01");
        assert_eq!(Value::Date(20_816).to_string(), "2026-12-29");
        assert_eq!(Value::Date(-1).as_input(), "1969-12-31");
        assert_eq!(Value::Text("2026-12-29".into()).as_date(), Some(20_816));
        assert_eq!(Value::Text(" 1970-01-02 ".into()).as_date(), Some(1));
        assert_eq!(Value::Date(7).as_date(), Some(7));
        for bad in [
            "",
            "2026-02-30",
            "2026-12-29T00:00",
            "2026-12-29 00:00:00",
            "today",
        ] {
            assert_eq!(Value::Text(bad.into()).as_date(), None, "{bad}");
        }
        assert_eq!(Value::Int(3).as_date(), None);
        assert_eq!(Value::Instant(0).as_date(), None);
        // Each week of eight centuries reads back as it was written.
        for days in (-146_097..146_097).step_by(7) {
            let text = Value::Date(days).as_input();
            assert_eq!(Value::Text(text.clone()).as_date(), Some(days), "{text}");
        }
    }

    #[test]
    fn an_instant_writes_as_rfc_3339_in_utc() {
        assert_eq!(Value::Instant(0).as_input(), "1970-01-01T00:00:00Z");
        assert_eq!(
            Value::Instant(DAY * 20_816 + 52_200 * MICROS).as_input(),
            "2026-12-29T14:30:00Z"
        );
        assert_eq!(Value::Instant(-1).as_input(), "1969-12-31T23:59:59.999999Z");
        assert_eq!(Value::Instant(DAY * 59).to_string(), "1970-03-01T00:00:00Z");
        // Each week of eight centuries reads back as it was written.
        for days in (-146_097..146_097).step_by(7) {
            let at = days * DAY + 3_723 * MICROS;
            let text = Value::Instant(at).as_input();
            assert_eq!(Value::Text(text.clone()).as_instant(), Some(at), "{text}");
        }
    }
}
